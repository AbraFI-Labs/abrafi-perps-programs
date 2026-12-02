//! Pure parts of a chunk: where a follower's side sits in the slice, its
//! share of a phase, the slice's own entry verdict and the copyable entry.
//! The instruction runs in `tests/settlement/copy_chunk.rs`.
use super::*;
use crate::instructions::copy::copy_mandate::CopyMode;
use crate::instructions::copy::follower::gate_entry_skip;
use crate::instructions::settlement::auth::order::{SIDE_BUY, SIDE_SELL};
use crate::state::copy::{CopyMandate, StrategyState, SLICE_NO_SKIP};

const LOT: u64 = 10_000;
const MID: u64 = 100_000_000_000;
const SLICE: u64 = 100_040_000_000;

/// The EX-10 plan: copiers buy 1.0, faders sell 0.6, one maker reserves 0.4.
fn ex10() -> SliceTerms {
    let mut demand = [[0; 2]; 2];
    demand[usize::from(SIDE_BUY)][SLICE_ENTRY] = 1_000_000;
    demand[usize::from(SIDE_SELL)][SLICE_ENTRY] = 600_000;
    SliceTerms {
        excess_side: Some(SIDE_BUY),
        mid: MID,
        slice_price: SLICE,
        cross: 600_000,
        served: [0, 1_000_000],
        demand,
        lot: LOT,
    }
}

#[test]
fn allowance_prices_excess_at_slice_price_and_deficit_at_mid() {
    let t = ex10();
    assert_eq!(side_terms(&t, SIDE_BUY), Some((true, SLICE)));
    assert_eq!(side_terms(&t, SIDE_SELL), Some((false, MID)));
    // A slice with no crossing has nobody on the other side.
    let mut maker_only = t;
    maker_only.cross = 0;
    maker_only.mid = 0;
    assert_eq!(side_terms(&maker_only, SIDE_SELL), None);
    assert_eq!(side_terms(&maker_only, SIDE_BUY), Some((true, SLICE)));
    // Balanced demand: both sides cross at the midpoint.
    let mut balanced = t;
    balanced.excess_side = None;
    assert_eq!(side_terms(&balanced, SIDE_BUY), Some((false, MID)));
    assert_eq!(side_terms(&balanced, SIDE_SELL), Some((false, MID)));
    // An excess side with no capacity has no price.
    let mut empty = t;
    empty.slice_price = 0;
    assert_eq!(side_terms(&empty, SIDE_BUY), None);
}

#[test]
fn allowance_ratio_one_on_deficit_side() {
    let t = ex10();
    // The deficit side is served in full whatever the excess side's share.
    assert_eq!(
        phase_share(&t, SIDE_SELL, false, SLICE_ENTRY, 600_000).unwrap(),
        (600_000, 600_000)
    );
    assert_eq!(
        phase_share(&t, SIDE_SELL, false, SLICE_EXIT, 30_000).unwrap(),
        (30_000, 30_000)
    );
    // Covered capacity on the excess side is also ratio one.
    assert_eq!(
        phase_share(&t, SIDE_BUY, true, SLICE_ENTRY, 400_000).unwrap(),
        (400_000, 400_000)
    );
    assert_eq!(
        phase_share(&t, SIDE_BUY, true, SLICE_ENTRY, 0).unwrap(),
        (0, 0)
    );
}

#[test]
fn allowance_capped_by_served_share_on_excess_side() {
    let mut t = ex10();
    // Only 0.6 of the 1.0 demanded can be served (no maker reserved).
    t.served = [0, 600_000];
    // Sized 0.5: 0.3 pro rata, plus one lot for the largest remainder.
    assert_eq!(
        phase_share(&t, SIDE_BUY, true, SLICE_ENTRY, 500_000).unwrap(),
        (310_000, 300_000)
    );
    // Sized 0.25: 0.15 exactly; the lot is still added, capped at sized.
    assert_eq!(
        phase_share(&t, SIDE_BUY, true, SLICE_ENTRY, 250_000).unwrap(),
        (160_000, 150_000)
    );
    // Sized 0.255 (not a lot multiple): 0.153 rounds down to 0.15.
    assert_eq!(
        phase_share(&t, SIDE_BUY, true, SLICE_ENTRY, 255_000).unwrap(),
        (160_000, 150_000)
    );
    // Sized one lot: never more than sized.
    assert_eq!(
        phase_share(&t, SIDE_BUY, true, SLICE_ENTRY, LOT).unwrap(),
        (LOT, 0)
    );
    // A phase with no demand allows nothing.
    assert_eq!(
        phase_share(&t, SIDE_BUY, true, SLICE_EXIT, 500_000).unwrap(),
        (0, 0)
    );
}

fn mandate(mode: CopyMode, activated_slot: u64) -> CopyMandate {
    let mut data = vec![0u8; crate::state::copy::CopyMandate::LEN];
    data[..8].copy_from_slice(CopyMandate::DISCRIMINATOR);
    let mut m = CopyMandate::try_deserialize(&mut data.as_slice()).unwrap();
    m.mode = mode;
    m.strategy_version = 1;
    m.activated_slot = activated_slot;
    m
}

fn zeroed<T: AccountDeserialize + anchor_lang::Discriminator>(len: usize) -> T {
    let mut data = vec![0u8; len];
    data[..8].copy_from_slice(T::DISCRIMINATOR);
    T::try_deserialize(&mut data.as_slice()).unwrap()
}

fn strategy() -> Strategy {
    let mut s: Strategy = zeroed(Strategy::LEN);
    s.leader = Pubkey::new_from_array([9; 32]);
    s.state = StrategyState::Live;
    s.copy_allowed = true;
    s.eligibility_version = 1;
    s
}

fn roles() -> (VegaState, ProtocolConfig) {
    (zeroed(VegaState::LEN), zeroed(ProtocolConfig::LEN))
}

/// Every reason the strategy read at chunk time stops entries, while none of
/// them stops an exit at chunk time (a hold applies to the fills made
/// during it, through the record).
#[test]
fn entries_skipped_for_each_strategy_reason_exits_kept() {
    let (root, mut config) = roles();
    let m = mandate(CopyMode::Copy, 0);
    let cases: [(fn(&mut Strategy), CopySkipReason); 5] = [
        (
            |s| s.state = StrategyState::Paused,
            CopySkipReason::StrategyPaused,
        ),
        (|s| s.authority_paused = true, CopySkipReason::StrategyHeld),
        (
            |s| s.state = StrategyState::WindingDown,
            CopySkipReason::StrategyWindingDown,
        ),
        (|s| s.copy_allowed = false, CopySkipReason::StrategyMode),
        (
            |s| s.eligibility_version = 2,
            CopySkipReason::StrategyVersion,
        ),
    ];
    for (edit, reason) in cases {
        let mut s = strategy();
        edit(&mut s);
        let g = StrategyGate {
            strategy: &s,
            root: &root,
            config: &config,
            follower_leads: false,
            run_first_slot: 0,
        };
        assert_eq!(gate_entry_skip(&g, &m), Some(reason));
        assert_eq!(policy::held_exit_skip(&s), None, "{reason:?}");
    }
    // The leader became a role key after the slice opened.
    let s = strategy();
    config.settler = s.leader;
    let g = StrategyGate {
        strategy: &s,
        root: &root,
        config: &config,
        follower_leads: false,
        run_first_slot: 0,
    };
    assert_eq!(
        gate_entry_skip(&g, &m),
        Some(CopySkipReason::StrategyRoleKey)
    );
    assert_eq!(policy::held_exit_skip(&s), None);
}

#[test]
fn stale_signal_allows_exits_only() {
    // The slice's own verdict at opening comes first for every follower.
    assert_eq!(
        slice_entry_skip(false, CopySkipReason::SignalAge as u8, 1_000_000),
        Some(CopySkipReason::SignalAge)
    );
    assert_eq!(
        slice_entry_skip(false, CopySkipReason::StrategyPaused as u8, 1_000_000),
        Some(CopySkipReason::StrategyPaused)
    );
    // An unknown tag still stops entries.
    assert_eq!(
        slice_entry_skip(false, 0xF0, 1_000_000),
        Some(CopySkipReason::SignalAge)
    );
    // A fully blocked run has nothing copyable even with entries open.
    assert_eq!(
        slice_entry_skip(true, SLICE_NO_SKIP, 0),
        Some(CopySkipReason::NothingToCopy)
    );
    assert_eq!(slice_entry_skip(true, SLICE_NO_SKIP, 1), None);
    // Exits read none of it: a live strategy stops no exit.
    assert_eq!(policy::held_exit_skip(&strategy()), None);
}

#[test]
fn before_subscription_skips_entries() {
    let (root, config) = roles();
    let s = strategy();
    let gate = |run_first_slot| StrategyGate {
        strategy: &s,
        root: &root,
        config: &config,
        follower_leads: false,
        run_first_slot,
    };
    let m = mandate(CopyMode::Copy, 100);
    assert_eq!(
        gate_entry_skip(&gate(99), &m),
        Some(CopySkipReason::BeforeSubscription)
    );
    assert_eq!(gate_entry_skip(&gate(100), &m), None);
    assert_eq!(gate_entry_skip(&gate(101), &m), None);
}

#[test]
fn entries_copy_only_the_copyable_part_of_the_run() {
    // An increase of 10 with 4 blocked mirrors 6.
    assert_eq!(copyable_entry(10, 10, 6), 6);
    // A flip whose entry part is 6 of a run of 10, 5 blocked: at most 1,
    // since the blocked fills may be the entry's.
    assert_eq!(copyable_entry(6, 10, 5), 1);
    // Fully blocked: nothing.
    assert_eq!(copyable_entry(10, 10, 0), 0);
    assert_eq!(copyable_entry(10, 10, 10), 10);
}

#[test]
fn given_quantities_are_whole_lots_or_the_whole_sized_amount() {
    assert!(whole_lots(0, 0, LOT));
    assert!(whole_lots(2 * LOT, 3 * LOT, LOT));
    assert!(!whole_lots(LOT + 1, 3 * LOT, LOT));
    assert!(!whole_lots(LOT - 1, LOT - 1 + LOT, LOT));
    // A full exit of a holding a lot does not divide.
    assert!(whole_lots(LOT + 7, LOT + 7, LOT));
    // Below a lot never runs.
    assert!(!whole_lots(7, 7, LOT));
}

#[test]
fn the_follower_limit_is_the_program_cap_or_a_lower_ceiling() {
    assert_eq!(chunk_follower_cap(0), MAX_CHUNK_FOLLOWERS);
    assert_eq!(chunk_follower_cap(2), 2);
    assert_eq!(chunk_follower_cap(u16::MAX), MAX_CHUNK_FOLLOWERS);
}

// ── Legs and the residual ──

/// A follower of its own wallet.
fn party(side: u8, exit: u64, entry: u64) -> LegParty {
    LegParty {
        side: Some(side),
        exit,
        entry,
        owner: Pubkey::new_unique(),
    }
}

/// Chunk makers of their own wallets, with what is left of each reservation.
fn makers(available: &[u64]) -> Vec<LegMaker> {
    available
        .iter()
        .map(|&available| LegMaker {
            available,
            owner: Pubkey::new_unique(),
        })
        .collect()
}

fn leg(follower: u8, counter: Counter, phase: Phase, quantity: u64) -> ChunkLeg {
    ChunkLeg {
        follower,
        counter,
        phase,
        quantity,
    }
}

#[test]
fn legs_run_exits_first_and_a_counterparty_fills_its_exit_first() {
    // Follower 0 (buy side) exits 2 then enters 3; follower 1 (sell side)
    // exits 1 and enters 4; listed entry first for the counterparty's sake.
    let followers = [party(SIDE_BUY, 2, 3), party(SIDE_SELL, 1, 4)];
    let legs = [
        leg(0, Counter::Follower(1), Phase::Exit, 2),
        leg(0, Counter::Follower(1), Phase::Entry, 3),
    ];
    let p = check_legs(SIDE_BUY, true, &followers, &[], &legs).unwrap();
    assert_eq!(p.cross, 5);
    assert_eq!((p.lead_used, p.counter_used), ([2, 3], [1, 4]));
    assert_eq!(p.run.len(), 2);
    assert_eq!(p.run[0].phase, Phase::Exit);
    // The counterparty's exit (1) fills first, then its entry.
    assert_eq!((p.run[0].counter_exit, p.run[0].counter_entry), (1, 1));
    assert_eq!((p.run[1].counter_exit, p.run[1].counter_entry), (0, 3));
    // Listed entry first for another follower: exits still run first.
    let followers = [
        party(SIDE_BUY, 0, 3),
        party(SIDE_SELL, 0, 5),
        party(SIDE_BUY, 2, 0),
    ];
    let legs = [
        leg(0, Counter::Follower(1), Phase::Entry, 3),
        leg(2, Counter::Follower(1), Phase::Exit, 2),
    ];
    let p = check_legs(SIDE_BUY, true, &followers, &[], &legs).unwrap();
    assert_eq!(p.run[0].follower, 2);
    assert_eq!(p.run[1].follower, 0);
    // A maker leg uses the maker's reservation.
    let followers = [party(SIDE_BUY, 0, 4)];
    let p = check_legs(
        SIDE_BUY,
        true,
        &followers,
        &makers(&[5]),
        &[leg(0, Counter::Maker(0), Phase::Entry, 4)],
    )
    .unwrap();
    assert_eq!((p.cross, p.maker_use.clone()), (0, vec![4]));
}

#[test]
fn legs_with_wrong_sides_indices_sums_or_order_refused() {
    let bad = |lead, has_excess, f: &[LegParty], available: &[u64], legs: &[ChunkLeg]| {
        let e = check_legs(lead, has_excess, f, &makers(available), legs).unwrap_err();
        assert_eq!(e, error!(CopyError::LegInvalid));
    };
    let f = [party(SIDE_BUY, 0, 3), party(SIDE_SELL, 0, 3)];
    // 1. Sides: the lead follower on the other side, or two on one side.
    bad(
        SIDE_BUY,
        true,
        &f,
        &[],
        &[leg(1, Counter::Follower(0), Phase::Entry, 3)],
    );
    let same = [party(SIDE_BUY, 0, 3), party(SIDE_BUY, 0, 3)];
    bad(
        SIDE_BUY,
        true,
        &same,
        &[],
        &[leg(0, Counter::Follower(1), Phase::Entry, 3)],
    );
    // 2. Indices: a follower or maker out of range, or zero quantity.
    bad(
        SIDE_BUY,
        true,
        &f,
        &[],
        &[leg(2, Counter::Follower(1), Phase::Entry, 3)],
    );
    bad(
        SIDE_BUY,
        true,
        &f,
        &[],
        &[leg(0, Counter::Follower(5), Phase::Entry, 3)],
    );
    bad(
        SIDE_BUY,
        true,
        &f,
        &[],
        &[leg(0, Counter::Maker(0), Phase::Entry, 3)],
    );
    bad(
        SIDE_BUY,
        true,
        &f,
        &[],
        &[leg(0, Counter::Follower(1), Phase::Entry, 0)],
    );
    // A maker without an excess side.
    bad(
        SIDE_BUY,
        false,
        &[party(SIDE_BUY, 0, 3)],
        &[3],
        &[leg(0, Counter::Maker(0), Phase::Entry, 3)],
    );
    // 3. Sums: short of the follower's entry, or the counterparty's; a
    // follower with quantities but no leg; a maker over its reservation or
    // unused.
    bad(
        SIDE_BUY,
        true,
        &f,
        &[],
        &[leg(0, Counter::Follower(1), Phase::Entry, 2)],
    );
    bad(
        SIDE_BUY,
        true,
        &[party(SIDE_BUY, 0, 3), party(SIDE_SELL, 0, 4)],
        &[],
        &[leg(0, Counter::Follower(1), Phase::Entry, 3)],
    );
    bad(SIDE_BUY, true, &f, &[], &[]);
    bad(
        SIDE_BUY,
        true,
        &[party(SIDE_BUY, 0, 3)],
        &[2],
        &[leg(0, Counter::Maker(0), Phase::Entry, 3)],
    );
    bad(
        SIDE_BUY,
        true,
        &f,
        &[5],
        &[leg(0, Counter::Follower(1), Phase::Entry, 3)],
    );
    // 4. Phase: the leg fills the follower's exit, which it has none of.
    bad(
        SIDE_BUY,
        true,
        &f,
        &[],
        &[leg(0, Counter::Follower(1), Phase::Exit, 3)],
    );
    // 5. Order: a follower's exit leg listed after its entry leg.
    let flip = [party(SIDE_BUY, 2, 3), party(SIDE_SELL, 0, 5)];
    bad(
        SIDE_BUY,
        true,
        &flip,
        &[],
        &[
            leg(0, Counter::Follower(1), Phase::Entry, 3),
            leg(0, Counter::Follower(1), Phase::Exit, 2),
        ],
    );
    // A follower with no side may have no quantity.
    let none = [LegParty {
        side: None,
        exit: 0,
        entry: 1,
        owner: Pubkey::new_unique(),
    }];
    bad(SIDE_BUY, true, &none, &[], &[]);
}

/// A leg between two accounts of one wallet is refused (`SelfTrade`): a
/// follower against another follower of its wallet (copy in one account,
/// fade in another), or against its own wallet's maker order. The same
/// wallet's two followers on one side, never crossed, pass.
#[test]
fn a_leg_between_two_accounts_of_one_wallet_is_refused() {
    let wallet = Pubkey::new_unique();
    let own = |side, exit, entry| LegParty {
        owner: wallet,
        ..party(side, exit, entry)
    };
    let self_trade = error!(CopyError::SelfTrade);
    // Follower against follower of the same wallet.
    let f = [own(SIDE_BUY, 0, 3), own(SIDE_SELL, 0, 3)];
    let legs = [leg(0, Counter::Follower(1), Phase::Entry, 3)];
    assert_eq!(
        check_legs(SIDE_BUY, true, &f, &[], &legs).unwrap_err(),
        self_trade
    );
    // Follower against its own wallet's maker.
    let m = [LegMaker {
        available: 3,
        owner: wallet,
    }];
    let legs = [leg(0, Counter::Maker(0), Phase::Entry, 3)];
    assert_eq!(
        check_legs(SIDE_BUY, true, &[own(SIDE_BUY, 0, 3)], &m, &legs).unwrap_err(),
        self_trade
    );
    // The same follower against another wallet's maker passes.
    check_legs(SIDE_BUY, true, &[own(SIDE_BUY, 0, 3)], &makers(&[3]), &legs).unwrap();
    // The wallet's two accounts each meet another wallet: allowed.
    let f = [
        own(SIDE_BUY, 0, 3),
        party(SIDE_SELL, 0, 3),
        party(SIDE_BUY, 0, 2),
        own(SIDE_SELL, 0, 2),
    ];
    let legs = [
        leg(0, Counter::Follower(1), Phase::Entry, 3),
        leg(2, Counter::Follower(3), Phase::Entry, 2),
    ];
    check_legs(SIDE_BUY, true, &f, &[], &legs).unwrap();
    // Crossing them instead is refused, whichever leg names them.
    let legs = [
        leg(0, Counter::Follower(3), Phase::Entry, 2),
        leg(0, Counter::Follower(1), Phase::Entry, 1),
        leg(2, Counter::Follower(1), Phase::Entry, 2),
    ];
    assert_eq!(
        check_legs(SIDE_BUY, true, &f, &[], &legs).unwrap_err(),
        self_trade
    );
}

#[test]
fn residual_check_runs_before_any_leg() {
    let price = |gap| LegPrice {
        counter: MID,
        lead: SLICE,
        gap,
    };
    // A crossing above the midpoint holds its gap; a dearer maker releases.
    let g = residual_check(0, &[price(24), price(-24)]).unwrap();
    assert_eq!((g.residual, g.held, g.released), (0, 24, 24));
    // The same negative gap first, on an empty residual: the whole chunk is
    // refused before any leg runs.
    assert_eq!(
        residual_check(0, &[price(-24)]).unwrap_err(),
        error!(CopyError::PriceResidual)
    );
    // An earlier chunk's residual covers it.
    let g = residual_check(30, &[price(-24)]).unwrap();
    assert_eq!((g.residual, g.held, g.released), (6, 0, 24));
    assert_eq!(
        residual_check(23, &[price(-24)]).unwrap_err(),
        error!(CopyError::PriceResidual)
    );
}

#[test]
fn leg_prices_come_from_the_roles_within_the_fill_bound() {
    // Buy excess at the slice price against a seller at the midpoint.
    let p = leg_price(SIDE_BUY, SLICE, MID, 600_000, MID, 500).unwrap();
    assert_eq!(p.gap, 600_000 * 40_000_000);
    // Sell excess below the midpoint the buyer pays: the venue keeps it.
    let p = leg_price(SIDE_SELL, MID - 10, MID, 3, MID, 500).unwrap();
    assert_eq!(p.gap, 30);
    // The market's band (5% here) is the bound; beyond it is refused.
    assert!(leg_price(SIDE_BUY, MID + MID / 20, MID, 1, MID, 500).is_ok());
    assert_eq!(
        leg_price(SIDE_BUY, MID + MID / 20 + 1, MID, 1, MID, 500).unwrap_err(),
        error!(VegaError::InvalidOracle)
    );
}

/// The band is the market's `max_fill_deviation_bps`, on either party's
/// price: a 1% band admits a price 1% away and refuses one atom beyond it.
#[test]
fn leg_prices_use_the_market_band() {
    let edge = MID + MID / 100;
    assert!(leg_price(SIDE_BUY, edge, MID, 1, MID, 100).is_ok());
    assert!(leg_price(SIDE_SELL, MID, edge, 1, MID, 100).is_ok());
    for (lead, counter) in [(edge + 1, MID), (MID, edge + 1)] {
        assert_eq!(
            leg_price(SIDE_BUY, lead, counter, 1, MID, 100).unwrap_err(),
            error!(VegaError::InvalidOracle)
        );
    }
    assert_eq!(
        leg_price(SIDE_BUY, SLICE, MID, 1, MID, 3).unwrap_err(),
        error!(VegaError::InvalidOracle)
    );
}

/// A copied entry meets the minimum at exactly the minimum notional: $10
/// is 0.1 at $100, one atom less is refused.
#[test]
fn copied_entry_minimum() {
    let usd = 1_000_000;
    assert!(meets_minimum(100_000, 100 * usd, 10 * usd));
    assert!(!meets_minimum(99_999, 100 * usd, 10 * usd));
    assert!(!meets_minimum(100_000, 100 * usd - 1, 10 * usd));
    assert!(meets_minimum(u64::MAX, u64::MAX, u64::MAX));
}

/// The per-account cap as the kernel will check it: the entry notional of
/// the position after the exit and the entry, rounded up, with a margin of
/// one numerator unit per leg; no check for an entry that does not add risk
/// or without a cap.
#[test]
fn copied_entry_cap() {
    let usd: i128 = 1_000_000;
    // $100.
    let price = 100_000_000u64;
    // Flat, buying 1.0 ($100): within $101, not within $99.
    assert!(entry_within_cap((0, 0), SIDE_BUY, 0, 1_000_000, price, Some(101_000_000)).unwrap());
    assert!(!entry_within_cap((0, 0), SIDE_BUY, 0, 1_000_000, price, Some(99_000_000)).unwrap());
    // Exactly at the cap: the margin rounds a whole atom up, so the entry is
    // skipped one atom early rather than refused by the kernel.
    assert!(!entry_within_cap((0, 0), SIDE_BUY, 0, 1_000_000, price, Some(100_000_000)).unwrap());
    // Long 1.0 at $100 ($100 basis) adds 0.5: $150.
    let held = (1_000_000, 100 * usd * 1_000_000);
    assert!(entry_within_cap(held, SIDE_BUY, 0, 500_000, price, Some(151_000_000)).unwrap());
    assert!(!entry_within_cap(held, SIDE_BUY, 0, 500_000, price, Some(149_000_000)).unwrap());
    // Short 1.0: a buy exit of 0.4 and a buy entry of 0.2 only reduce it,
    // so the entry adds no risk and is never capped.
    let short = (-1_000_000, -100 * usd * 1_000_000);
    assert!(entry_within_cap(short, SIDE_BUY, 400_000, 200_000, price, Some(0)).unwrap());
    // The same buys flipping the short to 0.5 long: capped on $50.
    assert!(
        entry_within_cap(short, SIDE_BUY, 1_000_000, 500_000, price, Some(51_000_000)).unwrap()
    );
    assert!(
        !entry_within_cap(short, SIDE_BUY, 1_000_000, 500_000, price, Some(49_000_000)).unwrap()
    );
    // Sell side mirrors the buy side.
    assert!(!entry_within_cap((0, 0), SIDE_SELL, 0, 1_000_000, price, Some(99_000_000)).unwrap());
    // No cap, or no entry: always within.
    assert!(entry_within_cap((0, 0), SIDE_BUY, 0, u64::MAX / 2, price, None).unwrap());
    assert!(entry_within_cap(held, SIDE_BUY, 0, 0, price, Some(0)).unwrap());
}

#[test]
fn leg_and_residual_arithmetic_refuses_instead_of_wrapping() {
    let overflow = error!(VegaError::MathOverflow);
    // A residual at the top of i128 plus any positive gap.
    let gap = |gap| LegPrice {
        counter: MID,
        lead: SLICE,
        gap,
    };
    assert_eq!(residual_check(i128::MAX, &[gap(1)]).unwrap_err(), overflow);
    assert_eq!(
        residual_check(0, &[gap(i128::MAX), gap(1)]).unwrap_err(),
        overflow
    );
    // u64 extremes: a full u64 quantity at a one-unit price gap fits i128;
    // a price at u64::MAX is outside the fill bound of any real index.
    let p = leg_price(SIDE_BUY, u64::MAX, u64::MAX - 1, u64::MAX, u64::MAX, 500).unwrap();
    assert_eq!(p.gap, i128::from(u64::MAX));
    assert_eq!(
        leg_price(SIDE_SELL, u64::MAX, 1, 1, u64::MAX, 500).unwrap_err(),
        error!(VegaError::InvalidOracle)
    );
    // Leg sums beyond u64 refuse.
    let followers = [party(SIDE_BUY, 0, u64::MAX), party(SIDE_SELL, 0, u64::MAX)];
    let legs = [
        leg(0, Counter::Follower(1), Phase::Entry, u64::MAX),
        leg(0, Counter::Follower(1), Phase::Entry, 1),
    ];
    assert_eq!(
        check_legs(SIDE_BUY, true, &followers, &[], &legs).unwrap_err(),
        overflow
    );
}

#[test]
fn unheld_exit_share_takes_the_held_atoms_out_of_the_reduction() {
    use sizing::ExitShare::{All, Fraction};
    use sizing::Intent::{Close, Decrease, Flip, Increase, Open};
    const U: u64 = 1_000_000;
    let before = 10 * U as i128;
    let frac = |r: u64| Fraction {
        reduced: u128::from(r),
        of: u128::from(10 * U),
    };
    // Zero held: the leader's share is unchanged, whatever it is.
    for (share, intent) in [(All, Close), (frac(4 * U), Decrease), (All, Increase)] {
        assert_eq!(
            unheld_exit_share(share, intent, before, 4 * U, 0),
            Some(share)
        );
    }
    // Partial: a decrease of 4 with 1 held mirrors 3 of 10.
    assert_eq!(
        unheld_exit_share(frac(4 * U), Decrease, before, 4 * U, U),
        Some(frac(3 * U))
    );
    // A close of 10 with 3 held: 7 of 10, rounded down later.
    assert_eq!(
        unheld_exit_share(All, Close, before, 10 * U, 3 * U),
        Some(frac(7 * U))
    );
    // A short works the same way.
    assert_eq!(
        unheld_exit_share(All, Close, -before, 10 * U, 3 * U),
        Some(frac(7 * U))
    );
    // A flip of 15 from 10 whose held atoms all fell past the reduction
    // records none against exits: the exit stays whole.
    assert_eq!(unheld_exit_share(All, Flip, before, 15 * U, 0), Some(All));
    // A flip with 4 held atoms inside the reduction: 6 of 10.
    assert_eq!(
        unheld_exit_share(All, Flip, before, 15 * U, 4 * U),
        Some(frac(6 * U))
    );
    // Every reducing atom held: nothing mirrors.
    assert_eq!(
        unheld_exit_share(frac(4 * U), Decrease, before, 4 * U, 4 * U),
        None
    );
    assert_eq!(unheld_exit_share(All, Close, before, 10 * U, 10 * U), None);
    assert_eq!(unheld_exit_share(All, Flip, before, 15 * U, 10 * U), None);
    // The forced exit of an opposite holding follows the run's entry: kept
    // while any of the run is unheld, skipped when all of it is held.
    for intent in [Open, Increase] {
        assert_eq!(
            unheld_exit_share(All, intent, before, 4 * U, 3 * U),
            Some(All)
        );
        assert_eq!(unheld_exit_share(All, intent, before, 4 * U, 4 * U), None);
    }
}

#[test]
fn unheld_exit_part_by_intent() {
    use sizing::Intent::{Close, Decrease, Flip, Increase, Open};
    // Reducing runs: the reduction less the held atoms.
    assert_eq!(sizing::unheld_exit_part(Decrease, 10, 4, 1), 3);
    assert_eq!(sizing::unheld_exit_part(Close, -10, 10, 3), 7);
    assert_eq!(sizing::unheld_exit_part(Flip, 10, 15, 4), 6);
    assert_eq!(sizing::unheld_exit_part(Flip, 10, 15, 10), 0);
    // Runs that only add: the whole run less the held atoms.
    assert_eq!(sizing::unheld_exit_part(Open, 0, 5, 2), 3);
    assert_eq!(sizing::unheld_exit_part(Increase, 3, 5, 5), 0);
}

/// A held part above the exit part is a recording bug: debug builds stop on
/// it rather than saturate silently.
#[test]
#[cfg(debug_assertions)]
#[should_panic(expected = "held part above the exit part")]
fn a_held_part_above_the_exit_part_is_caught_in_debug() {
    sizing::unheld_exit_part(sizing::Intent::Decrease, 10, 4, 9);
}

#[test]
fn an_unheld_share_never_exits_more_than_the_unheld_reduction() {
    // A holding of 7 lots and a leader reducing 10 → 3 with 1 of 7 held:
    // floor(7 × 6 / 10) = 4.2 → 4 lots, below the 4.9 of the whole run.
    let lot = 10_000u64;
    let decrease = sizing::ExitShare::Fraction { reduced: 7, of: 10 };
    let share = unheld_exit_share(decrease, sizing::Intent::Decrease, 10, 7, 1).unwrap();
    assert_eq!(share, sizing::ExitShare::Fraction { reduced: 6, of: 10 });
    let q = sizing::exit_quantity(7 * lot as i128, share, lot).unwrap();
    assert_eq!(q, u128::from(4 * lot));
    // Rounded down to a lot: 7 lots × 1/10 is 0.7 lot, so nothing.
    let share = unheld_exit_share(decrease, sizing::Intent::Decrease, 10, 7, 6).unwrap();
    assert_eq!(
        sizing::exit_quantity(7 * lot as i128, share, lot).unwrap(),
        0
    );
}

fn leaked(key: Pubkey) -> AccountInfo<'static> {
    AccountInfo::new(
        Box::leak(Box::new(key)),
        false,
        false,
        Box::leak(Box::new(0u64)),
        Box::leak(Vec::new().into_boxed_slice()),
        Box::leak(Box::new(Pubkey::default())),
        false,
        0,
    )
}

fn flat_portfolio() -> crate::clearing_core::ClearingPortfolio {
    zeroed(crate::clearing_core::CLEARING_PORTFOLIO_LEN)
}

fn collateral_list(has_debt: bool, mints: &[Pubkey]) -> FundingCollateral {
    FundingCollateral {
        version: crate::state::FUNDING_COLLATERAL_VERSION,
        epoch: 0,
        pool: Pubkey::new_unique(),
        trader_account: Pubkey::new_unique(),
        bump: 0,
        has_debt,
        balances: mints
            .iter()
            .map(|m| crate::state::FundingCollateralBalance {
                mint: *m,
                amount: 1,
                ..Default::default()
            })
            .collect(),
    }
}

/// Under recognition 1 a party that holds counted collateral but has no
/// debt is marked like a party in debt: the shared tail must carry its
/// record, and each leg takes exactly the records its fill reads.
#[test]
fn the_shared_tail_carries_the_record_of_a_collateral_holder_under_recognition() {
    let mint = Pubkey::new_unique();
    let (a, b, c) = (
        Pubkey::new_unique(),
        Pubkey::new_unique(),
        Pubkey::new_unique(),
    );
    let p = flat_portfolio();
    let (la, lb, lc) = (
        collateral_list(false, &[mint]),
        collateral_list(false, &[]),
        collateral_list(true, &[]),
    );
    let parties: Vec<TailParty> = vec![(a, &p, &la), (b, &p, &lb), (c, &p, &lc)];
    let keys: Vec<Pubkey> = (0..6).map(|_| Pubkey::new_unique()).collect();
    // Pair of the mint, then config, pool, A's record and C's record.
    let tail: &'static [AccountInfo<'static>] = Box::leak(
        keys.iter()
            .map(|k| leaked(*k))
            .collect::<Vec<_>>()
            .into_boxed_slice(),
    );
    let t = shared_tail(tail, Pubkey::new_unique(), (true, 1), &parties).unwrap();
    assert_eq!(t.marked, vec![a, c]);
    let (_, margin) = t.leg(&[], (a, &la), (b, &lb), (true, 1)).unwrap();
    assert_eq!(
        margin.iter().map(|x| x.key()).collect::<Vec<_>>(),
        vec![keys[0], keys[1], keys[2], keys[3], keys[4]]
    );
    let (_, margin) = t.leg(&[], (b, &lb), (c, &lc), (true, 1)).unwrap();
    assert_eq!(
        margin.iter().map(|x| x.key()).collect::<Vec<_>>(),
        vec![keys[2], keys[3], keys[5]]
    );
    // A's record left out: the count is wrong.
    let short: &'static [AccountInfo<'static>] = &tail[..5];
    assert_eq!(
        code(shared_tail(short, Pubkey::new_unique(), (true, 1), &parties).err()),
        u32::from(CopyError::SliceAccounts)
    );
    // Recognition 0: only the debt marker reads a record, as before.
    let t = shared_tail(short, Pubkey::new_unique(), (true, 0), &parties).unwrap();
    assert_eq!(t.marked, vec![c]);
    // Collateral margin off: the holder's collateral does not count.
    let off: &'static [AccountInfo<'static>] = &tail[2..5];
    let t = shared_tail(off, Pubkey::new_unique(), (false, 1), &parties).unwrap();
    assert_eq!(t.marked, vec![c]);
}

fn code(e: Option<Error>) -> u32 {
    match e {
        Some(Error::AnchorError(a)) => a.error_code_number,
        other => panic!("expected an Anchor error, got {other:?}"),
    }
}

// ── The reading a chunk runs on ──

fn reading(state: Option<settlement_rate::guard::RateState>) -> RateRead {
    use settlement_rate::guard::{Broken, Reading};
    RateRead {
        reading: match state {
            Some(state) => Ok(Reading {
                read: 950_000_000,
                anchor: 1_000_000_000,
                floor: 990_000_000,
                rate: if state == settlement_rate::guard::RateState::Valid {
                    1_000_000_000
                } else {
                    950_000_000
                },
                state,
            }),
            None => Err(Broken::NoBalance),
        },
        anchor: 1_000_000_000,
        blocks: Default::default(),
    }
}

fn run_leg(phase: Phase, counter: Counter, counter_exit: u64, counter_entry: u64) -> RunLeg {
    RunLeg {
        follower: 0,
        counter,
        phase,
        quantity: counter_exit + counter_entry,
        counter_exit,
        counter_entry,
    }
}

/// A chunk's rate from its legs: no leg runs at any reading (Valid rate,
/// else none); exit legs only (a maker's side whatever it does, a cross leg
/// whose counterparty also exits) run in Alarm at the read and refuse while
/// Broken; any entry, a flip or a counterparty entering needs Valid.
#[test]
fn chunk_rate_by_legs_and_reading() {
    use settlement_rate::guard::RateState::{Alarm, Valid};
    let alarm = u32::from(crate::errors::SettlementRateError::SettlementRateAlarm);
    let broken = u32::from(crate::errors::SettlementRateError::SettlementRateUnavailable);
    let exit_maker = run_leg(Phase::Exit, Counter::Maker(0), 0, 0);
    let exit_cross = run_leg(Phase::Exit, Counter::Follower(1), 6, 0);
    let exit_into_entry = run_leg(Phase::Exit, Counter::Follower(1), 2, 4);
    let entry = run_leg(Phase::Entry, Counter::Maker(0), 0, 0);
    let cases: Vec<(&str, Vec<RunLeg>, [core::result::Result<Option<u64>, u32>; 3])> = vec![
        ("no leg", vec![], [Ok(Some(1_000_000_000)), Ok(None), Ok(None)]),
        (
            "exit against a maker",
            vec![exit_maker],
            [Ok(Some(1_000_000_000)), Ok(Some(950_000_000)), Err(broken)],
        ),
        (
            "exits both sides",
            vec![exit_cross, exit_maker],
            [Ok(Some(1_000_000_000)), Ok(Some(950_000_000)), Err(broken)],
        ),
        (
            "counterparty enters",
            vec![exit_into_entry],
            [Ok(Some(1_000_000_000)), Err(alarm), Err(broken)],
        ),
        (
            "entry",
            vec![entry],
            [Ok(Some(1_000_000_000)), Err(alarm), Err(broken)],
        ),
        (
            "flip: exit then entry",
            vec![exit_maker, entry],
            [Ok(Some(1_000_000_000)), Err(alarm), Err(broken)],
        ),
        (
            "one exits, one enters",
            vec![exit_cross, entry],
            [Ok(Some(1_000_000_000)), Err(alarm), Err(broken)],
        ),
    ];
    for (label, run, expected) in cases {
        for (state, want) in [Some(Valid), Some(Alarm), None].into_iter().zip(expected) {
            let got = chunk_rate(&reading(state), &run).map_err(|e| code(Some(e)));
            assert_eq!(got, want, "{label} at {state:?}");
        }
    }
}

/// The shares a chunk adds to the slice's collected residual: its residual
/// change at the chunk's rate, a rise rounded down and a fall rounded up
/// (both against the reserve); nothing for no change, at any rate.
#[test]
fn residual_change_converts_the_chunk_delta() {
    let r105 = Some(1_050_000_000);
    assert_eq!(residual_change(7, 7, None).unwrap(), 0);
    assert_eq!(
        code(residual_change(0, 1, None).err()),
        u32::from(crate::errors::SettlementRateError::ShareConversion)
    );
    assert_eq!(residual_change(0, 105_000_000, r105).unwrap(), 100_000_000);
    assert_eq!(residual_change(105_000_000, 0, r105).unwrap(), -100_000_000);
    assert_eq!(residual_change(0, 1, r105).unwrap(), 0);
    assert_eq!(residual_change(1, 0, r105).unwrap(), -1);
    assert_eq!(
        residual_change(0, 24_000_000_000_000, r105).unwrap(),
        22_857_142_857_142
    );
    assert_eq!(
        residual_change(0, 5, Some(crate::math::share_ledger::PAR)).unwrap(),
        5
    );
    assert_eq!(
        code(residual_change(i128::MIN, 1, r105).err()),
        u32::from(VegaError::MathOverflow)
    );
}

/// The chunk's exposure backstop: a chunk whose legs net to zero and leave
/// the book flat passes; any residue refuses with `ExposureMismatch` (9516).
#[test]
fn exposure_backstop_refuses_any_residue() {
    let mismatch: anchor_lang::error::Error = crate::errors::CopyError::ExposureMismatch.into();
    assert_eq!(u32::from(crate::errors::CopyError::ExposureMismatch), 9516);
    require_flat_exposure(0, 0).unwrap();
    for (moved, book) in [(1, 0), (-1, 0), (0, 1), (0, -1), (i128::MAX, i128::MIN)] {
        assert_eq!(require_flat_exposure(moved, book).unwrap_err(), mismatch);
    }
}
