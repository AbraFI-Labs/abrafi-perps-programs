use anchor_lang::prelude::*;
use proptest::prelude::*;
use vega_liquidity::state::LotKind;

use super::*;
use crate::errors::{CreditLineError, LiquidationError, MarketRulesError, VegaError};
use crate::state::config::{COLLATERAL_RECOGNITION_LINE_CAPPED, COLLATERAL_RECOGNITION_OFF};

const ATOM: i128 = 1_000_000;
const USD_CASH: i128 = 1_000_000_000_000;
const BTC: u64 = 1_000_000;
const LOT: u64 = 1_000;
const DAY: i64 = 86_400;
const HOUR: i64 = 3_600;

fn is_err<T: std::fmt::Debug>(r: Result<T>, e: impl Into<anchor_lang::error::Error>) {
    assert_eq!(r.unwrap_err(), e.into());
}

/// A Unix time `secs` after the Monday 00:00 UTC of the week of 2026-11-16.
fn monday(secs: i64) -> i64 {
    // 2026-11-16 00:00:00 UTC, a Monday.
    1_794_787_200 + secs
}

fn key(b: u8) -> Pubkey {
    Pubkey::new_from_array([b; 32])
}

// ── Property generators: each mixes its domain's edge values with random ones ──

macro_rules! edged_fn {
    ($name:ident, $t:ty) => {
        fn $name() -> BoxedStrategy<$t> {
            prop_oneof![
                Just(<$t>::MIN),
                Just(<$t>::MIN + 1),
                Just(0 as $t),
                Just(1 as $t),
                Just(<$t>::MAX - 1),
                Just(<$t>::MAX),
                any::<$t>(),
            ]
            .boxed()
        }
    };
    ($name:ident, $t:ty, signed) => {
        fn $name() -> BoxedStrategy<$t> {
            prop_oneof![
                Just(<$t>::MIN),
                Just(<$t>::MIN + 1),
                Just(-1 as $t),
                Just(0 as $t),
                Just(1 as $t),
                Just(<$t>::MAX - 1),
                Just(<$t>::MAX),
                any::<$t>(),
            ]
            .boxed()
        }
    };
}
edged_fn!(eu16, u16);
edged_fn!(eu32, u32);
edged_fn!(eu64, u64);
edged_fn!(eu128, u128);
edged_fn!(ei64, i64, signed);
edged_fn!(ei128, i128, signed);

/// A bounded range with its two ends and their neighbours mixed in.
macro_rules! edged_range {
    ($lo:expr, $hi:expr) => {
        prop_oneof![
            Just($lo),
            Just($lo + 1),
            Just($hi - 1),
            Just($hi),
            $lo..=$hi
        ]
        .boxed()
    };
}

/// A signed range with its ends, their neighbours, -1, 0 and 1 mixed in.
fn ei128_in(lo: i128, hi: i128) -> BoxedStrategy<i128> {
    prop_oneof![
        Just(lo),
        Just(lo + 1),
        Just(-1i128),
        Just(0i128),
        Just(1i128),
        Just(hi - 1),
        Just(hi),
        lo..=hi,
    ]
    .boxed()
}

/// A lot (with its edges) and a value around it: 0, 1, lot − 1, lot,
/// lot + 1, 3 lots − 1, the u64 edges, or anything.
fn lot_and_around() -> BoxedStrategy<(u64, u64)> {
    prop_oneof![
        Just(1u64),
        Just(2u64),
        Just(u64::MAX - 1),
        Just(u64::MAX),
        1u64..100_000
    ]
    .prop_flat_map(|lot| {
        (
            Just(lot),
            prop_oneof![
                Just(0u64),
                Just(1u64),
                Just(lot - 1),
                Just(lot),
                Just(lot.saturating_add(1)),
                Just(lot.saturating_mul(3).saturating_sub(1)),
                Just(u64::MAX - 1),
                Just(u64::MAX),
                any::<u64>(),
            ],
        )
    })
    .boxed()
}

fn key_bytes() -> BoxedStrategy<[u8; 32]> {
    prop_oneof![Just([0u8; 32]), Just([255u8; 32]), any::<[u8; 32]>()].boxed()
}

// ── Target ──

#[test]
fn target_default_is_mm() {
    assert_eq!(liquidation_target(4_600, 9_200, 10_000).unwrap(), 4_600);
    assert_eq!(liquidation_target(5, 5, 10_000).unwrap(), 5);
    assert_eq!(liquidation_target(0, 0, 10_000).unwrap(), 0);
}

/// The target is relative to maintenance margin: 10,000 bps (the default)
/// is MM exactly, a buffer raises it, rounded up, never past IM.
#[test]
fn target_is_mm_with_a_buffer_up_to_im() {
    assert_eq!(liquidation_target(4_600, 9_200, 10_000).unwrap(), 4_600);
    assert_eq!(liquidation_target(4_600, 9_200, 15_000).unwrap(), 6_900);
    assert_eq!(liquidation_target(4_600, 9_200, 20_000).unwrap(), 9_200);
    assert_eq!(liquidation_target(4_600, 5_000, 20_000).unwrap(), 5_000);
    assert_eq!(liquidation_target(7, 100, 15_000).unwrap(), 11);
    assert_eq!(liquidation_target(0, 0, 10_000).unwrap(), 0);
}

#[test]
fn target_rounds_up() {
    // 7 × 1.0001 = 7.0007: up to 8.
    assert_eq!(liquidation_target(7, 10, 10_001).unwrap(), 8);
    // An exact product stays: 8 × 1.5 = 12.
    assert_eq!(liquidation_target(8, 20, 15_000).unwrap(), 12);
}

#[test]
fn target_refuses_im_below_mm() {
    is_err(
        liquidation_target(10, 9, 10_000),
        LiquidationError::MarginInputsInvalid,
    );
    is_err(
        liquidation_target(u128::MAX, 0, 10_000),
        LiquidationError::MarginInputsInvalid,
    );
}

#[test]
fn target_refuses_bps_outside_the_bounds() {
    for bps in [0, 1, 9_999, 20_001, u16::MAX] {
        is_err(
            liquidation_target(0, 10, bps),
            LiquidationError::PolicyValueInvalid,
        );
    }
}

#[test]
fn target_full_range() {
    assert_eq!(
        liquidation_target(u128::MAX, u128::MAX, 10_000).unwrap(),
        u128::MAX
    );
    // A buffered product above u128 is above IM: capped there, never an error.
    assert_eq!(
        liquidation_target(u128::MAX, u128::MAX, 20_000).unwrap(),
        u128::MAX
    );
    assert_eq!(
        liquidation_target(u128::MAX / 2, u128::MAX, 20_000).unwrap(),
        u128::MAX - 1
    );
    assert_eq!(liquidation_target(1, u128::MAX, 10_000).unwrap(), 1);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]
    #[test]
    fn prop_target_monotone_and_bounded(mm in eu128(), extra in eu128(), a in edged_range!(10_000u16, 20_000u16), b in edged_range!(10_000u16, 20_000u16)) {
        let im = mm.saturating_add(extra);
        let (lo, hi) = (a.min(b), a.max(b));
        let t_lo = liquidation_target(mm, im, lo).unwrap();
        let t_hi = liquidation_target(mm, im, hi).unwrap();
        prop_assert!(mm <= t_lo && t_lo <= t_hi && t_hi <= im);
        // The exact value rounded up (the floor when the division is exact,
        // else floor + 1), capped at IM; IM alone when the quotient does not
        // fit u128 (it is then above IM).
        match crate::math::copy::mul_div_floor(mm, u128::from(lo), 10_000) {
            Some(f) => {
                let exact = crate::math::copy::mul_div_ceil(mm, u128::from(lo), 10_000) == Some(f);
                let up = if exact { f } else { f.saturating_add(1) };
                prop_assert_eq!(t_lo, up.min(im));
            }
            None => prop_assert_eq!(t_lo, im),
        }
    }
}

// ── Quota ──

#[test]
fn quota_zero_depth() {
    assert_eq!(side_quota(10 * LOT, 0, 2_500, 0, 100, LOT).unwrap(), 0);
}

#[test]
fn quota_lot_boundary() {
    // 25% of 4 lots: exactly 1 lot.
    assert_eq!(
        side_quota(10 * LOT, 4 * LOT, 2_500, 0, 100, LOT).unwrap(),
        LOT
    );
    // 25% of 4 lots − 4 atoms: 1 lot − 1 atom, floored to 0.
    assert_eq!(
        side_quota(10 * LOT, 4 * LOT - 4, 2_500, 0, 100, LOT).unwrap(),
        0
    );
    // 1 lot + 1 atom: floored to 1 lot.
    assert_eq!(
        side_quota(10 * LOT, 4 * LOT + 4, 2_500, 0, 100, LOT).unwrap(),
        LOT
    );
}

#[test]
fn quota_capped_by_demand() {
    // Depth share 25 lots, demand 3.5 lots: 3 lots.
    assert_eq!(
        side_quota(3 * LOT + LOT / 2, 100 * LOT, 2_500, 0, 100, LOT).unwrap(),
        3 * LOT
    );
}

#[test]
fn quota_notional_cap() {
    // Shared-round example: 4 BTC of bids, 25%: 1 BTC, no notional cap.
    let mark = 100_000 * 1_000_000; // $100,000
    assert_eq!(
        side_quota(10 * BTC, 4 * BTC, 2_500, 0, mark, LOT).unwrap(),
        BTC
    );
    // A $50,000.5 cap: 0.500005 BTC, floored to lots: 0.5 BTC.
    let cap = 50_000_500_000; // quote micro-units
    assert_eq!(
        side_quota(10 * BTC, 4 * BTC, 2_500, cap, mark, LOT).unwrap(),
        BTC / 2
    );
    // A cap above the share leaves the share.
    assert_eq!(
        side_quota(10 * BTC, 4 * BTC, 2_500, u64::MAX, mark, LOT).unwrap(),
        BTC
    );
}

#[test]
fn quota_u64_max_depth() {
    let q = side_quota(u64::MAX, u64::MAX, 10_000, u64::MAX, 1, 1).unwrap();
    assert_eq!(q, u64::MAX);
    let q = side_quota(u64::MAX, u64::MAX, 10_000, 0, u64::MAX, LOT).unwrap();
    assert_eq!(q, u64::MAX - u64::MAX % LOT);
}

#[test]
fn quota_zero_mark() {
    is_err(
        side_quota(LOT, LOT, 10_000, 0, 0, LOT),
        LiquidationError::PriceInvalid,
    );
}

#[test]
fn quota_zero_lot() {
    is_err(
        side_quota(LOT, LOT, 10_000, 0, 1, 0),
        MarketRulesError::InvalidMarketRules,
    );
}

#[test]
fn quota_share_bounds() {
    is_err(
        side_quota(LOT, LOT, 0, 0, 1, LOT),
        LiquidationError::PolicyValueInvalid,
    );
    is_err(
        side_quota(LOT, LOT, 10_001, 0, 1, LOT),
        LiquidationError::PolicyValueInvalid,
    );
    assert_eq!(side_quota(LOT, LOT, 1, 0, 1, 1).unwrap(), 0);
}

// ── Fair share ──

fn ev(k: u8, start_slot: u64, remaining: u64) -> FairEvent {
    FairEvent {
        trader_account: key(k),
        start_slot,
        rounds_waited: 0,
        remaining_at_round_start: remaining,
        joined_after_open: false,
    }
}

fn shares(quota: u64, events: &[FairEvent]) -> Vec<u64> {
    fair_shares(quota, LOT, events).unwrap().shares
}

/// The two-pass chunked allocation over `chunks` (each in priority order,
/// consecutive), as the liquidation rounds run it.
fn chunked(quota: u64, lot: u64, sorted: &[FairEvent], cuts: &[usize]) -> Result<Vec<u64>> {
    let total: u128 = sorted
        .iter()
        .filter(|e| e.active())
        .map(|e| u128::from(e.remaining_at_round_start))
        .sum();
    let mut bounds = vec![0usize];
    bounds.extend(cuts.iter().copied().filter(|c| *c > 0 && *c < sorted.len()));
    bounds.push(sorted.len());
    bounds.sort();
    bounds.dedup();
    let mut parts = 0u128;
    for w in bounds.windows(2) {
        for e in sorted[w[0]..w[1]].iter().filter(|e| e.active()) {
            parts += u128::from(fair_part(quota, lot, total, e.remaining_at_round_start)?);
        }
    }
    let mut state = FairAllocation::start(quota, lot, parts)?;
    let mut out = vec![];
    for w in bounds.windows(2) {
        out.extend(fair_shares_chunk(quota, lot, total, &sorted[w[0]..w[1]], &mut state)?.shares);
    }
    state.finish(total)?;
    Ok(out)
}

#[test]
fn fair_share_boundaries() {
    // 6 and 2 lots, quota 4 lots: 3 and 1 lot pro rata, nothing left over.
    let e = [ev(1, 10, 6 * LOT), ev(2, 20, 2 * LOT)];
    let s = shares(4 * LOT, &e);
    assert_eq!(s, vec![3 * LOT, LOT]);
    // Exactly the share fills; one lot more, or one atom past it, is refused.
    check_fair_share(true, s[0], 0, s[0]).unwrap();
    is_err(
        check_fair_share(true, s[0], 0, s[0] + LOT),
        LiquidationError::FairShareExceeded,
    );
    is_err(
        check_fair_share(true, s[0], s[0], 1),
        LiquidationError::FairShareExceeded,
    );
    // In the second half only the quota applies.
    check_fair_share(false, s[0], s[0], 4 * LOT).unwrap();
    // 5 and 3 lots, quota 4: 2.5 and 1.5, floored to 2 and 1; the leftover
    // lot to the older event: 3 and 1.
    assert_eq!(
        shares(4 * LOT, &[ev(1, 10, 5 * LOT), ev(2, 20, 3 * LOT)]),
        vec![3 * LOT, LOT]
    );
    // A sub-lot rest of the quota stays unassigned.
    assert_eq!(shares(4 * LOT + 999, &e), vec![3 * LOT, LOT]);
    // fair_part and the leftover count directly.
    assert_eq!(
        fair_part(4 * LOT, LOT, 8 * u128::from(LOT), 5 * LOT).unwrap(),
        2 * LOT
    );
    assert_eq!(
        fair_leftover_lots(4 * LOT, LOT, 3 * u128::from(LOT)).unwrap(),
        1
    );
    is_err(fair_part(4, LOT, 1, 2), VegaError::InvalidAccount);
    is_err(fair_leftover_lots(4, LOT, 5), VegaError::InvalidAccount);
}

#[test]
fn fair_share_late_joiner_and_single_event() {
    // Joined after the round opened: 0 in the fair phase, not starved.
    let mut late = ev(2, 5, 6 * LOT);
    late.joined_after_open = true;
    let r = fair_shares(4 * LOT, LOT, &[ev(1, 10, 2 * LOT), late]).unwrap();
    assert_eq!(r.shares, vec![4 * LOT, 0]);
    assert_eq!(r.starved, vec![false, false]);
    is_err(
        check_fair_share(true, 0, 0, LOT),
        LiquidationError::FairShareExceeded,
    );
    // Alone: the whole quota (in lots).
    assert_eq!(shares(4 * LOT, &[ev(1, 10, 9 * LOT)]), vec![4 * LOT]);
    // Quota 0: starved; nothing remaining; no events.
    assert_eq!(
        fair_shares(0, LOT, &[ev(1, 1, LOT)]).unwrap().starved,
        vec![true]
    );
    assert_eq!(shares(4 * LOT, &[ev(1, 1, 0)]), vec![0]);
    assert_eq!(
        fair_shares(4 * LOT, LOT, &[]).unwrap(),
        FairShares::default()
    );
    // Lot 0; the same trader twice.
    is_err(fair_shares(4, 0, &[]), MarketRulesError::InvalidMarketRules);
    is_err(
        fair_shares(4 * LOT, LOT, &[ev(1, 1, LOT), ev(1, 2, LOT)]),
        VegaError::InvalidAccount,
    );
}

#[test]
fn fair_share_quota_below_events_by_priority() {
    // Quota 2 lots, 4 equal events: parts 0; 2 leftover lots to the two oldest.
    let e = [
        ev(4, 40, LOT),
        ev(1, 10, LOT),
        ev(3, 30, LOT),
        ev(2, 20, LOT),
    ];
    let r = fair_shares(2 * LOT, LOT, &e).unwrap();
    assert_eq!(r.shares, vec![0, LOT, 0, LOT]);
    assert_eq!(r.starved, vec![true, false, true, false]);
    // Next round the starved come first.
    let mut next = e;
    for (n, s) in next.iter_mut().zip(&r.starved) {
        n.rounds_waited = next_rounds_waited(n.rounds_waited, *s).unwrap();
    }
    assert_eq!(
        fair_shares(2 * LOT, LOT, &next).unwrap().shares,
        vec![LOT, 0, LOT, 0]
    );
    // Same start slot and wait: the lower key first.
    assert_eq!(shares(LOT, &[ev(9, 10, LOT), ev(3, 10, LOT)]), vec![0, LOT]);
    assert_eq!(next_rounds_waited(3, false).unwrap(), 0);
    assert_eq!(next_rounds_waited(3, true).unwrap(), 4);
    // Saturates at u8::MAX, never an error (never stall).
    assert_eq!(next_rounds_waited(u8::MAX - 1, true).unwrap(), u8::MAX);
    assert_eq!(next_rounds_waited(u8::MAX, true).unwrap(), u8::MAX);
    assert_eq!(next_rounds_waited(u8::MAX, false).unwrap(), 0);
}

#[test]
fn fair_phase_is_the_first_half() {
    let (s, e) = (1_000, 1_010);
    assert!(in_fair_phase(1_000, s, e).unwrap());
    assert!(in_fair_phase(1_004, s, e).unwrap());
    assert!(!in_fair_phase(1_005, s, e).unwrap());
    // Odd interval 11: the fair phase is 5 s (rounded down).
    assert!(!in_fair_phase(1_005, s, 1_011).unwrap());
    // A 1 s round has no fair phase.
    assert!(!in_fair_phase(1_000, s, 1_001).unwrap());
    is_err(
        in_fair_phase(1_000, s, s),
        LiquidationError::PolicyValueInvalid,
    );
    is_err(
        in_fair_phase(0, i64::MIN, i64::MAX),
        VegaError::MathOverflow,
    );
}

#[test]
fn one_lot_quota_serves_a_younger_event_that_waited_longer_first() {
    // Oldest event 1 waited 0 rounds; younger events 2 and 3 waited 2 and 1.
    let mut e = [ev(1, 10, 5 * LOT), ev(2, 20, 5 * LOT), ev(3, 30, 5 * LOT)];
    e[1].rounds_waited = 2;
    e[2].rounds_waited = 1;
    let r = fair_shares(LOT, LOT, &e).unwrap();
    assert_eq!(r.shares, vec![0, LOT, 0]);
    assert_eq!(r.starved, vec![true, false, true]);
}

#[test]
fn one_lot_quota_is_round_robin_without_starvation() {
    // Quota 1 lot, 5 equal events: each gets the lot once in 5 rounds, in
    // order 1, 2, 3, 4, 5, then again from 1; nobody waits more than 4 rounds.
    let mut e: Vec<FairEvent> = (1..=5).map(|k| ev(k, u64::from(k), 100 * LOT)).collect();
    let mut served = vec![];
    for _ in 0..10 {
        let r = fair_shares(LOT, LOT, &e).unwrap();
        assert_eq!(r.shares.iter().sum::<u64>(), LOT);
        served.push(r.shares.iter().position(|s| *s == LOT).unwrap() + 1);
        for (x, st) in e.iter_mut().zip(&r.starved) {
            x.rounds_waited = next_rounds_waited(x.rounds_waited, *st).unwrap();
            assert!(x.rounds_waited <= 4);
        }
    }
    assert_eq!(served, vec![1, 2, 3, 4, 5, 1, 2, 3, 4, 5]);
}

#[test]
fn fair_share_worked_example() {
    // Quota 4 lots, remaining 1, 1, 1 and 97 lots (oldest first): pro rata
    // 0.04, 0.04, 0.04, 3.88 → 0, 0, 0, 3; the leftover lot to the oldest.
    let e = [
        ev(1, 1, LOT),
        ev(2, 2, LOT),
        ev(3, 3, LOT),
        ev(4, 4, 97 * LOT),
    ];
    assert_eq!(shares(4 * LOT, &e), vec![LOT, 0, 0, 3 * LOT]);
    // Quota 10: 0, 0, 0, 9.7 → 9; one leftover lot: 1, 0, 0, 9.
    assert_eq!(shares(10 * LOT, &e), vec![LOT, 0, 0, 9 * LOT]);
}

#[test]
fn many_small_events_cannot_crowd_out_a_large_one() {
    // 100 one-lot events against one 1,000-lot event, quota 10 lots: the
    // large event gets its pro-rata share every round (9 of 10 lots at the
    // start), the small ones the leftover lot in turn.
    let mut e: Vec<FairEvent> = (0..100u8)
        .map(|k| ev(k + 1, u64::from(k) + 2, LOT))
        .collect();
    e.push(FairEvent {
        trader_account: key(200),
        start_slot: 1,
        rounds_waited: 0,
        remaining_at_round_start: 1_000 * LOT,
        joined_after_open: false,
    });
    let big = e.len() - 1;
    for _round in 0..50 {
        let total: u64 = e.iter().map(|x| x.remaining_at_round_start).sum();
        if total == 0 {
            break;
        }
        let quota = side_quota(total, 40 * LOT, 2_500, 0, 1, LOT).unwrap();
        let r = fair_shares(quota, LOT, &e).unwrap();
        let pro_rata =
            u128::from(quota) * u128::from(e[big].remaining_at_round_start) / u128::from(total);
        let pro_rata = pro_rata as u64 - pro_rata as u64 % LOT;
        assert!(
            r.shares[big] >= pro_rata,
            "large event below its pro-rata share"
        );
        assert!(r.shares.iter().map(|s| u128::from(*s)).sum::<u128>() <= u128::from(quota));
        for (x, (sh, st)) in e.iter_mut().zip(r.shares.iter().zip(&r.starved)) {
            x.remaining_at_round_start -= (*sh).min(x.remaining_at_round_start);
            x.rounds_waited = next_rounds_waited(x.rounds_waited, *st).unwrap();
        }
    }
    // At the first round the large event took 9 of the 10 lots.
    let mut fresh: Vec<FairEvent> = (0..100u8)
        .map(|k| ev(k + 1, u64::from(k) + 2, LOT))
        .collect();
    fresh.push(FairEvent {
        trader_account: key(200),
        start_slot: 1,
        rounds_waited: 0,
        remaining_at_round_start: 1_000 * LOT,
        joined_after_open: false,
    });
    let r = fair_shares(10 * LOT, LOT, &fresh).unwrap();
    assert_eq!(
        r.shares[100],
        10 * LOT,
        "the oldest event also takes the one leftover lot"
    );
    assert_eq!(r.shares[..100].iter().sum::<u64>(), 0);
}

#[test]
fn chunked_allocation_matches_one_call() {
    let mut e: Vec<FairEvent> = (0..30u8)
        .map(|k| ev(k + 1, u64::from(k % 7), u64::from(k) * 37 * LOT + 13))
        .collect();
    e[3].rounds_waited = 2;
    e[4].joined_after_open = true;
    e.sort_by(|a, b| a.priority_cmp(b));
    let whole = fair_shares(17 * LOT, LOT, &e).unwrap().shares;
    for cuts in [vec![], vec![1], vec![10, 20], vec![1, 2, 3, 29]] {
        assert_eq!(
            chunked(17 * LOT, LOT, &e, &cuts).unwrap(),
            whole,
            "cuts {cuts:?}"
        );
    }
    // Out of priority order across chunks: refused.
    let mut swapped = e.clone();
    swapped.swap(0, 29);
    is_err(
        chunked(17 * LOT, LOT, &swapped, &[15]),
        VegaError::InvalidAccount,
    );
    // A chunk claiming more demand than the side's total: refused.
    let mut state = FairAllocation::start(17 * LOT, LOT, 0).unwrap();
    is_err(
        fair_shares_chunk(17 * LOT, LOT, 1, &e, &mut state),
        VegaError::InvalidAccount,
    );
    // A wrong first-pass parts total: too small is refused while the parts
    // are given, too large at the finish.
    let total: u128 = e
        .iter()
        .filter(|x| x.active())
        .map(|x| u128::from(x.remaining_at_round_start))
        .sum();
    let parts: u128 = e
        .iter()
        .filter(|x| x.active())
        .map(|x| u128::from(fair_part(17 * LOT, LOT, total, x.remaining_at_round_start).unwrap()))
        .sum();
    assert!(parts >= u128::from(LOT));
    let mut small = FairAllocation::start(17 * LOT, LOT, parts - u128::from(LOT)).unwrap();
    is_err(
        fair_shares_chunk(17 * LOT, LOT, total, &e, &mut small),
        VegaError::InvalidAccount,
    );
    let mut large = FairAllocation::start(17 * LOT, LOT, parts + u128::from(LOT)).unwrap();
    let given = fair_shares_chunk(17 * LOT, LOT, total, &e, &mut large).unwrap();
    assert!(given.shares.iter().map(|s| u128::from(*s)).sum::<u128>() <= u128::from(17 * LOT));
    is_err(large.finish(total), VegaError::InvalidAccount);
    let mut right = FairAllocation::start(17 * LOT, LOT, parts).unwrap();
    fair_shares_chunk(17 * LOT, LOT, total, &e, &mut right).unwrap();
    right.finish(total).unwrap();
    // A pass that misses demand: refused at the finish.
    let state = FairAllocation::start(17 * LOT, LOT, 0).unwrap();
    is_err(state.finish(1), VegaError::InvalidAccount);
}

fn arb_events_keyed(distinct: bool) -> BoxedStrategy<Vec<FairEvent>> {
    let slot = prop_oneof![
        Just(0u64),
        Just(1u64),
        Just(u64::MAX - 1),
        Just(u64::MAX),
        0u64..50,
        any::<u64>()
    ];
    let waited = prop_oneof![
        Just(0u8),
        Just(1u8),
        Just(u8::MAX - 1),
        Just(u8::MAX),
        0u8..4,
        any::<u8>()
    ];
    let rem = prop_oneof![
        Just(0u64),
        Just(1u64),
        Just(u64::MAX - 1),
        Just(u64::MAX),
        0u64..1_000_000,
        any::<u64>()
    ];
    prop::collection::vec((slot, waited, rem, any::<bool>(), 0u8..4), 0..24)
        .prop_map(move |v| {
            v.into_iter()
                .enumerate()
                .map(|(i, (slot, waited, rem, late, k))| FairEvent {
                    // Distinct keys for the share properties; a few shared keys
                    // for the no-panic property (the duplicate refusal path).
                    trader_account: Pubkey::new_from_array(
                        [if distinct { i as u8 + 1 } else { k }; 32],
                    ),
                    start_slot: slot,
                    rounds_waited: waited,
                    remaining_at_round_start: rem,
                    joined_after_open: late && rem % 7 == 0,
                })
                .collect()
        })
        .boxed()
}

fn arb_events() -> BoxedStrategy<Vec<FairEvent>> {
    arb_events_keyed(true)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(3_000))]
    #[test]
    fn prop_fair_share((lot, quota) in lot_and_around(), events in arb_events(), seed in any::<u64>()) {
        let r = fair_shares(quota, lot, &events).unwrap();
        let total: u128 = r.shares.iter().map(|s| u128::from(*s)).sum();
        // Never above the quota, for every input.
        prop_assert!(total <= u128::from(quota));
        let active: Vec<usize> = (0..events.len()).filter(|&i| events[i].active()).collect();
        let demand: u128 = active.iter().map(|&i| u128::from(events[i].remaining_at_round_start)).sum();
        let mut leftovers = 0u64;
        for i in 0..events.len() {
            prop_assert_eq!(r.shares[i] % lot, 0);
            if !events[i].active() {
                prop_assert_eq!(r.shares[i], 0);
                prop_assert!(!r.starved[i]);
                continue;
            }
            let part = fair_part(quota, lot, demand, events[i].remaining_at_round_start).unwrap();
            // Each share is the pro-rata part, or that plus one leftover lot.
            prop_assert!(r.shares[i] == part || r.shares[i] == part + lot);
            if r.shares[i] != part { leftovers += 1; }
            prop_assert_eq!(r.starved[i], r.shares[i] == 0);
        }
        // Fewer leftover lots than active events; at least one whenever an
        // active event is starved and the quota is a whole number of lots.
        prop_assert!(leftovers <= active.len().saturating_sub(1) as u64 || quota % lot != 0);
        if quota % lot == 0 && quota >= lot && r.starved.iter().any(|s| *s) {
            prop_assert!(leftovers >= 1);
        }
        // Deterministic and independent of the input order.
        prop_assert_eq!(&r, &fair_shares(quota, lot, &events).unwrap());
        let mut perm: Vec<usize> = (0..events.len()).collect();
        let mut x = seed;
        for k in (1..perm.len()).rev() {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            perm.swap(k, (x >> 33) as usize % (k + 1));
        }
        let shuffled: Vec<FairEvent> = perm.iter().map(|&i| events[i]).collect();
        let r2 = fair_shares(quota, lot, &shuffled).unwrap();
        for (j, &i) in perm.iter().enumerate() {
            prop_assert_eq!(r2.shares[j], r.shares[i]);
            prop_assert_eq!(r2.starved[j], r.starved[i]);
        }
        // Chunked in priority order equals one call.
        let mut sorted = events.clone();
        sorted.sort_by(|a, b| a.priority_cmp(b));
        let whole = fair_shares(quota, lot, &sorted).unwrap().shares;
        let cuts: Vec<usize> = (0..3).map(|k| ((seed >> (k * 8)) as usize) % (sorted.len() + 1)).collect();
        prop_assert_eq!(chunked(quota, lot, &sorted, &cuts).unwrap(), whole);
    }

    /// The starved branch: fewer quota lots than events, all small.
    #[test]
    fn prop_fair_share_starved_branch(n in 2usize..40, q_lots in 1u64..40, rems in prop::collection::vec(edged_range!(1u64, 3u64), 40), waits in prop::collection::vec(0u8..3, 40)) {
        let q_lots = q_lots.min(n as u64 - 1);
        let events: Vec<FairEvent> = (0..n).map(|i| FairEvent {
            trader_account: key(i as u8 + 1), start_slot: (i % 5) as u64, rounds_waited: waits[i],
            remaining_at_round_start: rems[i] * LOT, joined_after_open: false,
        }).collect();
        let r = fair_shares(q_lots * LOT, LOT, &events).unwrap();
        prop_assert!(r.shares.iter().sum::<u64>() <= q_lots * LOT);
        prop_assert!(r.starved.iter().any(|s| *s));
        // The served are exactly a prefix of the priority order among those
        // with no pro-rata part.
        let demand: u128 = events.iter().map(|e| u128::from(e.remaining_at_round_start)).sum();
        let mut zero_part: Vec<usize> = (0..n).filter(|&i| fair_part(q_lots * LOT, LOT, demand, events[i].remaining_at_round_start).unwrap() == 0).collect();
        zero_part.sort_by(|&a, &b| events[a].priority_cmp(&events[b]));
        let served: Vec<bool> = zero_part.iter().map(|&i| r.shares[i] > 0).collect();
        prop_assert!(served.windows(2).all(|w| w[0] || !w[1]), "leftovers must go in priority order");
    }

    /// Splitting one event's demand into N events never raises the total
    /// they receive beyond the leftover lots they take.
    #[test]
    fn prop_split_gains_nothing((lot, quota) in lot_and_around(), others in arb_events(), big in 1u64..1_000_000_000, pieces in prop::collection::vec(1u64..1_000, 1..12)) {
        let whole_key = key(250);
        let mut base: Vec<FairEvent> = others.into_iter().filter(|e| e.trader_account != whole_key).collect();
        base.retain(|e| e.trader_account.to_bytes()[0] < 200);
        let sum_pieces: u64 = pieces.iter().sum();
        let parts: Vec<u64> = pieces.iter().map(|p| big / sum_pieces * p).collect();
        let total_split: u64 = parts.iter().sum();
        prop_assume!(total_split > 0);
        let mut unsplit = base.clone();
        unsplit.push(FairEvent { trader_account: whole_key, start_slot: 0, rounds_waited: 0, remaining_at_round_start: total_split, joined_after_open: false });
        let r_un = fair_shares(quota, lot, &unsplit).unwrap();
        let demand: u128 = unsplit.iter().filter(|e| e.active()).map(|e| u128::from(e.remaining_at_round_start)).sum();
        let unsplit_part = fair_part(quota, lot, demand, total_split).unwrap();
        prop_assert!(r_un.shares[unsplit.len() - 1] >= unsplit_part);
        let mut split = base.clone();
        for (k, p) in parts.iter().enumerate() {
            split.push(FairEvent { trader_account: key(201 + k as u8), start_slot: 0, rounds_waited: 0, remaining_at_round_start: *p, joined_after_open: false });
        }
        let r_sp = fair_shares(quota, lot, &split).unwrap();
        let got: u64 = r_sp.shares[base.len()..].iter().sum();
        let leftovers: u64 = parts.iter().enumerate().map(|(k, p)| {
            let part = fair_part(quota, lot, demand, *p).unwrap();
            if r_sp.shares[base.len() + k] > part { lot } else { 0 }
        }).sum();
        prop_assert!(got - leftovers <= unsplit_part, "pro-rata parts of the pieces exceed the whole's");
    }

    /// Starvation bound: honest keeper, `rounds_waited` carried; no active
    /// event waits more than n − 1 consecutive rounds, whatever its size;
    /// every round uses the whole quota.
    #[test]
    fn prop_fair_share_starvation_bound(rems in prop::collection::vec(prop_oneof![Just(1u64), Just(2u64), Just(500u64), 1u64..50], 1..12), depth_lots in edged_range!(1u64, 39u64)) {
        let lot = LOT;
        let n = rems.len();
        let mut events: Vec<FairEvent> = rems.iter().enumerate().map(|(i, r)| ev(i as u8 + 1, i as u64, r * lot)).collect();
        let total: u64 = events.iter().map(|e| e.remaining_at_round_start).sum();
        let mut rounds = 0u64;
        while events.iter().any(|e| e.remaining_at_round_start > 0) {
            rounds += 1;
            let open: u64 = events.iter().map(|e| e.remaining_at_round_start).sum();
            let quota = side_quota(open, depth_lots * lot, 10_000, 0, 1, lot).unwrap();
            let r = fair_shares(quota, lot, &events).unwrap();
            prop_assert!(r.shares.iter().sum::<u64>() <= quota);
            let mut filled = 0u64;
            let mut mine = vec![0u64; n];
            for i in 0..n {
                let q = r.shares[i].min(events[i].remaining_at_round_start).min(quota - filled);
                if q > 0 {
                    check_fair_share(true, r.shares[i], mine[i], q).unwrap();
                    filled = admit_round_fill(filled, quota, q).unwrap();
                    mine[i] += q;
                    events[i].remaining_at_round_start -= q;
                }
            }
            for i in 0..n {
                let q = events[i].remaining_at_round_start.min(quota - filled);
                if q > 0 {
                    filled = admit_round_fill(filled, quota, q).unwrap();
                    events[i].remaining_at_round_start -= q;
                }
            }
            prop_assert_eq!(filled, quota, "a round always uses its whole quota here");
            for i in 0..n {
                events[i].rounds_waited = next_rounds_waited(events[i].rounds_waited, r.starved[i]).unwrap();
                prop_assert!(u64::from(events[i].rounds_waited) < n as u64, "waited {} with {} events", events[i].rounds_waited, n);
            }
        }
        prop_assert!(rounds <= total.div_ceil(depth_lots * lot));
    }
}

// ── Round close ──

#[test]
fn round_close_no_fill_fails() {
    let s = close_round_side(SideStreak::default(), 3 * LOT, 0, LOT, 7, 700).unwrap();
    assert_eq!(
        s,
        SideStreak {
            fail_streak: 1,
            streak_start_seq: 7,
            streak_start_ts: 700
        }
    );
    let s = close_round_side(s, 3 * LOT, 0, LOT, 8, 710).unwrap();
    assert_eq!(
        s,
        SideStreak {
            fail_streak: 2,
            streak_start_seq: 7,
            streak_start_ts: 700
        }
    );
}

/// Any fill is progress: 0.6 of a 1-unit quota (and a single lot) ends the
/// streak; only a round with no fill grows it.
#[test]
fn round_close_partial_fill_is_progress() {
    let running = SideStreak {
        fail_streak: 5,
        streak_start_seq: 3,
        streak_start_ts: 30,
    };
    let unit = 1_000_000u64;
    assert_eq!(
        close_round_side(running, unit, unit / 10 * 6, LOT, 8, 80).unwrap(),
        SideStreak::default()
    );
    assert_eq!(
        close_round_side(running, 3 * LOT, LOT, LOT, 8, 80).unwrap(),
        SideStreak::default()
    );
    assert_eq!(
        close_round_side(running, 3 * LOT, 0, LOT, 8, 80).unwrap(),
        SideStreak {
            fail_streak: 6,
            ..running
        }
    );
}

#[test]
fn round_close_quota_used_is_success() {
    let running = SideStreak {
        fail_streak: 5,
        streak_start_seq: 3,
        streak_start_ts: 30,
    };
    assert_eq!(
        close_round_side(running, 2 * LOT, 2 * LOT, LOT, 8, 80).unwrap(),
        SideStreak::default()
    );
}

#[test]
fn round_close_zero_quota_neutral() {
    let running = SideStreak {
        fail_streak: 5,
        streak_start_seq: 3,
        streak_start_ts: 30,
    };
    assert_eq!(
        close_round_side(running, 0, 0, LOT, 8, 80).unwrap(),
        running
    );
    assert_eq!(
        close_round_side(running, LOT - 1, 0, LOT, 8, 80).unwrap(),
        running
    );
    assert_eq!(
        close_round_side(SideStreak::default(), 0, 0, LOT, 8, 80).unwrap(),
        SideStreak::default()
    );
}

#[test]
fn round_close_overfill_refused() {
    is_err(
        close_round_side(SideStreak::default(), LOT, LOT + 1, LOT, 1, 0),
        LiquidationError::QuotaExceeded,
    );
    is_err(
        close_round_side(SideStreak::default(), LOT, 0, 0, 1, 0),
        MarketRulesError::InvalidMarketRules,
    );
    is_err(
        admit_round_fill(LOT, 2 * LOT, LOT + 1),
        LiquidationError::QuotaExceeded,
    );
    is_err(
        admit_round_fill(0, 2 * LOT, 0),
        LiquidationError::ZeroAmount,
    );
    is_err(
        admit_round_fill(u64::MAX, u64::MAX, 1),
        VegaError::MathOverflow,
    );
    assert_eq!(admit_round_fill(LOT, 2 * LOT, LOT).unwrap(), 2 * LOT);
}

#[test]
fn round_close_streak_overflow() {
    let s = SideStreak {
        fail_streak: u32::MAX,
        streak_start_seq: 1,
        streak_start_ts: 0,
    };
    is_err(
        close_round_side(s, LOT, 0, LOT, 2, 0),
        VegaError::MathOverflow,
    );
}

#[test]
fn round_zero_both_not_counted() {
    assert_eq!(next_round_seq(4, [0, 0], LOT).unwrap(), 4);
    assert_eq!(next_round_seq(4, [LOT - 1, 0], LOT).unwrap(), 4);
    assert_eq!(next_round_seq(4, [0, LOT], LOT).unwrap(), 5);
    assert_eq!(next_round_seq(0, [LOT, LOT], LOT).unwrap(), 1);
    is_err(
        next_round_seq(u64::MAX, [LOT, 0], LOT),
        VegaError::MathOverflow,
    );
}

#[test]
fn failed_seen_join_points() {
    // Streak of 5 failed rounds 10..=14; round 15 is open.
    let s = SideStreak {
        fail_streak: 5,
        streak_start_seq: 10,
        streak_start_ts: 0,
    };
    // Joined in round 3, before the streak: the whole streak.
    assert_eq!(failed_seen(15, s, 3).unwrap(), 5);
    // Joined in round 9 (mid-round): rounds 10..=14.
    assert_eq!(failed_seen(15, s, 9).unwrap(), 5);
    // Joined during the streak, in round 12: rounds 13 and 14.
    assert_eq!(failed_seen(15, s, 12).unwrap(), 2);
    // Joined in round 14, the last failure: 0.
    assert_eq!(failed_seen(15, s, 14).unwrap(), 0);
    assert_eq!(failed_seen(15, s, 15).unwrap(), 0);
    // No streak, or no round yet: 0.
    assert_eq!(failed_seen(15, SideStreak::default(), 0).unwrap(), 0);
    assert_eq!(failed_seen(0, s, 0).unwrap(), 0);
    // A neutral round inside the window is not counted past the streak.
    let s3 = SideStreak {
        fail_streak: 3,
        streak_start_seq: 10,
        streak_start_ts: 0,
    };
    assert_eq!(failed_seen(15, s3, 0).unwrap(), 3);
    assert_eq!(failed_seen(15, s, u64::MAX).unwrap(), 0);
}

#[test]
fn position_adl_due_boundaries() {
    let n = 60u32;
    let interval = 10u32;
    let s = SideStreak {
        fail_streak: n,
        streak_start_seq: 1,
        streak_start_ts: 1_000,
    };
    let at = 1_000 + i64::from(n * interval);
    assert!(position_adl_due(s, u64::from(n), n, interval, at).unwrap());
    // Each condition one short.
    assert!(!position_adl_due(
        SideStreak {
            fail_streak: n - 1,
            ..s
        },
        u64::from(n),
        n,
        interval,
        at
    )
    .unwrap());
    assert!(!position_adl_due(s, u64::from(n) - 1, n, interval, at).unwrap());
    assert!(!position_adl_due(s, u64::from(n), n, interval, at - 1).unwrap());
    is_err(
        position_adl_due(s, 1, 0, interval, at),
        LiquidationError::PolicyValueInvalid,
    );
    is_err(
        position_adl_due(s, 1, n, 0, at),
        LiquidationError::PolicyValueInvalid,
    );
    is_err(
        position_adl_due(
            SideStreak {
                streak_start_ts: i64::MAX,
                ..s
            },
            u64::from(n),
            n,
            interval,
            -2,
        ),
        VegaError::MathOverflow,
    );
}

// ── Bankruptcy, allowance, price bound ──

#[test]
fn bankruptcy_rounds_against_victim() {
    // Exact: 100 − 10/3 = 96.67 (long, up to 97); 100 + 3.33 (short, down to 103).
    assert_eq!(bankruptcy_price(VictimSide::Long, 10, 100, 3).unwrap(), 97);
    assert_eq!(
        bankruptcy_price(VictimSide::Short, 10, 100, 3).unwrap(),
        103
    );
    // Negative equity: 100 + 3.33 (long, up to 104); 100 − 3.33 (short, down to 96).
    assert_eq!(
        bankruptcy_price(VictimSide::Long, -10, 100, 3).unwrap(),
        104
    );
    assert_eq!(
        bankruptcy_price(VictimSide::Short, -10, 100, 3).unwrap(),
        96
    );
    // Exact division.
    assert_eq!(bankruptcy_price(VictimSide::Long, 9, 100, 3).unwrap(), 97);
    // Example: 1 BTC long, mark $92,000, equity $4,000: Pbk $88,000.
    let mark = 92_000 * 1_000_000;
    let pbk = bankruptcy_price(VictimSide::Long, 4_000 * USD_CASH, mark, BTC).unwrap();
    assert_eq!(pbk, 88_000 * 1_000_000);
}

#[test]
fn bankruptcy_non_positive() {
    // Cash covers everything: Pbk ≤ 0 for a long.
    let pbk = bankruptcy_price(VictimSide::Long, 200 * USD_CASH, 100 * 1_000_000, BTC).unwrap();
    assert!(pbk <= 0);
    let slip = slippage_bound(VictimSide::Long, 100 * 1_000_000, 250).unwrap();
    assert_eq!(
        price_bound(VictimSide::Long, 100 * 1_000_000, 250, pbk, 0).unwrap(),
        Some(slip)
    );
    assert_eq!(
        price_bound(VictimSide::Long, 100 * 1_000_000, 250, pbk, u128::MAX).unwrap(),
        Some(slip)
    );
    // A short with Pbk + allowance ≤ 0 admits no price: None, and every
    // price is refused, 0 included.
    let none = price_bound(VictimSide::Short, 100, 250, -50, 10).unwrap();
    assert_eq!(none, None);
    for price in [0u64, 1, 100, u64::MAX] {
        is_err(
            check_price_bound(VictimSide::Short, price, none),
            LiquidationError::PriceBound,
        );
    }
    assert_eq!(
        price_bound(VictimSide::Short, 100, 250, -50, 50).unwrap(),
        None
    );
}

#[test]
fn bankruptcy_zero_quantity() {
    is_err(
        bankruptcy_price(VictimSide::Long, 1, 100, 0),
        LiquidationError::ZeroAmount,
    );
    is_err(
        bankruptcy_price(VictimSide::Long, 1, 0, 1),
        LiquidationError::PriceInvalid,
    );
    is_err(
        bankruptcy_price(VictimSide::Long, i128::MIN, 1, 1),
        VegaError::MathOverflow,
    );
    is_err(
        bankruptcy_price(VictimSide::Short, i128::MAX, 1, 1),
        VegaError::MathOverflow,
    );
}

#[test]
fn allowance_zero() {
    assert_eq!(insurance_allowance(100, 60, 40, 7).unwrap(), 0);
    // Spent above the budget: 0, not an underflow.
    assert_eq!(insurance_allowance(100, 90, 40, 7).unwrap(), 0);
    assert_eq!(
        insurance_allowance(u64::MAX, u64::MAX, u64::MAX, 1).unwrap(),
        0
    );
    // 10 atoms over 3 atoms of quantity: 3,333,333.33 price units, floored.
    assert_eq!(insurance_allowance(10, 0, 0, 3).unwrap(), 3_333_333);
    assert_eq!(
        insurance_allowance(u64::MAX, 0, 0, 1).unwrap(),
        u128::from(u64::MAX) * 1_000_000
    );
}

#[test]
fn allowance_zero_quantity() {
    is_err(
        insurance_allowance(100, 0, 0, 0),
        LiquidationError::ZeroAmount,
    );
}

#[test]
fn price_bound_rounding_and_fallback() {
    // mark 101 × (1 − 2.5%) = 98.475: long ceil 99; short 103.525 floor 103.
    assert_eq!(slippage_bound(VictimSide::Long, 101, 250).unwrap(), 99);
    assert_eq!(slippage_bound(VictimSide::Short, 101, 250).unwrap(), 103);
    assert_eq!(
        slippage_bound(VictimSide::Short, u64::MAX, 9_999).unwrap(),
        u128::from(u64::MAX) * 19_999 / 10_000
    );
    is_err(
        slippage_bound(VictimSide::Long, 101, 10_000),
        LiquidationError::PolicyValueInvalid,
    );
    is_err(
        slippage_bound(VictimSide::Long, 0, 1),
        LiquidationError::PriceInvalid,
    );
    // Long: Pbk − allowance above the slippage bound wins.
    assert_eq!(
        price_bound(VictimSide::Long, 100, 1_000, 95, 2).unwrap(),
        Some(93)
    );
    assert_eq!(
        price_bound(VictimSide::Long, 100, 1_000, 95, 10).unwrap(),
        Some(90)
    );
    // Short mirror: the smaller.
    assert_eq!(
        price_bound(VictimSide::Short, 100, 1_000, 105, 2).unwrap(),
        Some(107)
    );
    assert_eq!(
        price_bound(VictimSide::Short, 100, 1_000, 105, 10).unwrap(),
        Some(110)
    );
    // Overflowing Pbk + allowance: the slippage bound.
    assert_eq!(
        price_bound(VictimSide::Short, 100, 1_000, i128::MAX, 1).unwrap(),
        Some(110)
    );
}

#[test]
fn check_price_bound_sides_and_zero() {
    // Long: at or above the bound passes; one below is refused.
    check_price_bound(VictimSide::Long, 93, Some(93)).unwrap();
    check_price_bound(VictimSide::Long, 200, Some(93)).unwrap();
    is_err(
        check_price_bound(VictimSide::Long, 92, Some(93)),
        LiquidationError::PriceBound,
    );
    // Short: at or below the bound passes; one above is refused.
    check_price_bound(VictimSide::Short, 107, Some(107)).unwrap();
    check_price_bound(VictimSide::Short, 1, Some(107)).unwrap();
    is_err(
        check_price_bound(VictimSide::Short, 108, Some(107)),
        LiquidationError::PriceBound,
    );
    // A price of 0 never passes, even against a bound of 0 or for a short.
    is_err(
        check_price_bound(VictimSide::Short, 0, Some(0)),
        LiquidationError::PriceBound,
    );
    is_err(
        check_price_bound(VictimSide::Short, 0, Some(107)),
        LiquidationError::PriceBound,
    );
    is_err(
        check_price_bound(VictimSide::Long, 0, Some(0)),
        LiquidationError::PriceBound,
    );
    // A long bound above any u64 price admits nothing.
    is_err(
        check_price_bound(VictimSide::Long, u64::MAX, Some(u128::from(u64::MAX) + 1)),
        LiquidationError::PriceBound,
    );
}

#[test]
fn reservation_rounds_up() {
    assert_eq!(
        reservation_past_bankruptcy(VictimSide::Long, 100, 100, 7).unwrap(),
        0
    );
    assert_eq!(
        reservation_past_bankruptcy(VictimSide::Long, 100, 150, 7).unwrap(),
        0
    );
    // 1 price unit × 3 atoms = 3 cash: 1 atom (up).
    assert_eq!(
        reservation_past_bankruptcy(VictimSide::Long, 100, 99, 3).unwrap(),
        1
    );
    assert_eq!(
        reservation_past_bankruptcy(VictimSide::Short, 100, 101, 1_000_000).unwrap(),
        1
    );
    assert_eq!(
        reservation_past_bankruptcy(VictimSide::Short, 100, 101, 1_000_001).unwrap(),
        2
    );
    assert_eq!(
        reservation_past_bankruptcy(VictimSide::Short, 100, 99, 5).unwrap(),
        0
    );
    is_err(
        reservation_past_bankruptcy(VictimSide::Long, i128::MAX, 0, u64::MAX),
        VegaError::MathOverflow,
    );
}

// ── Close size ──

fn close_case() -> CloseToTarget {
    // A 1 BTC long after liquidation round 1: 0.75 BTC long at mark $91,800 (fills at the mark),
    // equity 3,720.50, MM 5%, IM 10%, target = IM (the buffer at its most,
    // 20,000 bps of MM, is capped at IM).
    let mark = 91_800 * 1_000_000;
    CloseToTarget {
        side: VictimSide::Long,
        position: 3 * BTC / 4,
        lot: LOT,
        quota_left: 10 * BTC,
        mark,
        worst_price: mark,
        equity: 3_720_500 * USD_CASH / 1_000,
        target: 6_885 * USD_CASH as u128,
        mm_bps: 500,
        im_bps: 1_000,
        target_bps: 20_000,
        fee_bps: 100,
    }
}

#[test]
fn close_zero_when_at_target() {
    let mut c = close_case();
    c.equity = c.target as i128;
    assert_eq!(close_quantity_to_target(&c).unwrap(), 0);
    c.equity += 1;
    assert_eq!(close_quantity_to_target(&c).unwrap(), 0);
}

#[test]
fn close_reaches_target_minimally() {
    let c = close_case();
    let q = close_quantity_to_target(&c).unwrap();
    assert!(q > 0 && q % LOT == 0 && q <= c.position);
    let (e, t) = close_outcome(&c, q).unwrap();
    assert!(e >= t, "q {q}: {e} < {t}");
    // One lot less falls short (the slack is two cash units).
    let (e1, t1) = close_outcome(&c, q - LOT).unwrap();
    assert!(e1 < t1);
}

#[test]
fn close_all_when_close_cannot_help() {
    let mut c = close_case();
    // A fee of 10% with a target rate of 10%: each atom frees no more than it costs.
    c.fee_bps = 1_000;
    assert_eq!(close_quantity_to_target(&c).unwrap(), c.position);
    // A worst price far below the mark.
    let mut c = close_case();
    c.worst_price = c.mark / 2;
    assert_eq!(close_quantity_to_target(&c).unwrap(), c.position);
}

#[test]
fn close_capped_by_quota() {
    let mut c = close_case();
    c.quota_left = 2 * LOT + 7;
    assert_eq!(close_quantity_to_target(&c).unwrap(), 2 * LOT);
    let mut c = close_case();
    c.position = 5 * LOT + 3; // dust below a lot
    c.equity = -(10_000 * USD_CASH);
    assert_eq!(close_quantity_to_target(&c).unwrap(), 5 * LOT);
    c.position = LOT - 1;
    assert_eq!(close_quantity_to_target(&c).unwrap(), 0);
}

#[test]
fn close_input_errors() {
    let mut c = close_case();
    c.lot = 0;
    is_err(
        close_quantity_to_target(&c),
        MarketRulesError::InvalidMarketRules,
    );
    let mut c = close_case();
    c.mark = 0;
    is_err(close_quantity_to_target(&c), LiquidationError::PriceInvalid);
    let mut c = close_case();
    c.worst_price = 0;
    is_err(close_quantity_to_target(&c), LiquidationError::PriceInvalid);
    let mut c = close_case();
    c.im_bps = 400;
    is_err(
        close_quantity_to_target(&c),
        LiquidationError::MarginInputsInvalid,
    );
    for bps in [9_999, 20_001] {
        let mut c = close_case();
        c.target_bps = bps;
        is_err(
            close_quantity_to_target(&c),
            LiquidationError::PolicyValueInvalid,
        );
    }
    let mut c = close_case();
    c.target = u128::MAX;
    is_err(close_quantity_to_target(&c), VegaError::MathOverflow);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(3_000))]
    #[test]
    fn prop_close_size(
        long in any::<bool>(),
        position in edged_range!(0u64, 1_000_000_000_000u64),
        lot in edged_range!(1u64, 999_999u64),
        quota_left in eu64(),
        mark in edged_range!(1u64, 9_999_999_999_999u64),
        worst_bps in edged_range!(0u16, 9_999u16),
        equity in ei128_in(-(1i128 << 100), 1i128 << 100),
        target in edged_range!(0u128, 1u128 << 100),
        mm_bps in edged_range!(0u16, 4_999u16),
        extra in edged_range!(0u16, 4_999u16),
        target_bps in edged_range!(10_000u16, 20_000u16),
        fee_bps in edged_range!(0u16, 499u16),
    ) {
        let side = if long { VictimSide::Long } else { VictimSide::Short };
        let worst = match side {
            VictimSide::Long => (u128::from(mark) * u128::from(10_000 - worst_bps) / 10_000).max(1) as u64,
            VictimSide::Short => (u128::from(mark) * u128::from(10_000 + worst_bps) / 10_000).min(u128::from(u64::MAX)) as u64,
        };
        let c = CloseToTarget {
            side, position, lot, quota_left, mark, worst_price: worst, equity, target,
            mm_bps, im_bps: mm_bps + extra, target_bps, fee_bps,
        };
        let q = close_quantity_to_target(&c).unwrap();
        let cap = (position - position % lot).min(quota_left - quota_left % lot);
        // Never above the position or the quota, whole lots.
        prop_assert!(q <= position && q <= quota_left && q % lot == 0);
        prop_assert!(q <= cap);
        // Target reached in the model, or the book (quota) or the position is exhausted.
        let (e, t) = close_outcome(&c, q).unwrap();
        prop_assert!(e >= t || q == cap, "q {} cap {} e {} t {}", q, cap, e, t);
        // Deterministic.
        prop_assert_eq!(q, close_quantity_to_target(&c).unwrap());
    }

    #[test]
    fn prop_close_never_panics(
        long in any::<bool>(), position in eu64(), lot in eu64(), quota_left in eu64(),
        mark in eu64(), worst in eu64(), equity in ei128(), target in eu128(),
        mm_bps in eu16(), im_bps in eu16(), target_bps in eu16(), fee_bps in eu16(),
    ) {
        let c = CloseToTarget {
            side: if long { VictimSide::Long } else { VictimSide::Short },
            position, lot, quota_left, mark, worst_price: worst, equity, target,
            mm_bps, im_bps, target_bps, fee_bps,
        };
        if let Ok(q) = close_quantity_to_target(&c) {
            prop_assert!(q <= position && q <= quota_left);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(3_000))]
    /// The target-reaching path: equity just below the target, a close that
    /// can cure it well inside the position. The size reaches the target in
    /// the model without closing everything, and one lot less does not
    /// (up to the two-cash-unit slack).
    #[test]
    fn prop_close_reaches_nearby_target(
        long in any::<bool>(),
        position in edged_range!(1_000_000u64, 1_000_000_000u64),
        lot in edged_range!(1u64, 1_000u64),
        mark in edged_range!(1_000_000_000u64, 100_000_000_000u64),
        mm_bps in edged_range!(100u16, 1_000u16),
        extra in edged_range!(0u16, 1_000u16),
        target_bps in edged_range!(10_000u16, 20_000u16),
        fee_split in edged_range!(0u16, 100u16),
        target in edged_range!(0u128, 100_000_000_000_000_000_000u128),
        frac in edged_range!(0u64, 1_000u64),
    ) {
        let fee_bps = (u32::from(mm_bps) * u32::from(fee_split) / 200) as u16; // ≤ MM/2
        // A shortfall up to a quarter of what closing the whole position frees.
        let per_atom_floor = u128::from(mark) * u128::from(mm_bps) / 20_000;
        let max_short = per_atom_floor * u128::from(position) / 4;
        let shortfall = max_short * u128::from(frac) / 1_000;
        let c = CloseToTarget {
            side: if long { VictimSide::Long } else { VictimSide::Short },
            position, lot, quota_left: u64::MAX, mark, worst_price: mark,
            equity: target as i128 - shortfall as i128, target,
            mm_bps, im_bps: mm_bps + extra, target_bps, fee_bps,
        };
        let q = close_quantity_to_target(&c).unwrap();
        let cap = position - position % lot;
        let (e, t) = close_outcome(&c, q).unwrap();
        prop_assert!(e >= t, "q {} e {} t {}", q, e, t);
        if shortfall == 0 {
            prop_assert_eq!(q, 0);
        } else {
            prop_assert!(q > 0 && q < cap, "the cure path, not the close-all path: q {} cap {}", q, cap);
            let (e1, t1) = close_outcome(&c, q - lot).unwrap();
            prop_assert!(e1 < t1 + 3, "one lot less still reaches the target: q {}", q);
        }
    }
}

// ── ADL ──

#[test]
fn adl_score_ineligible() {
    assert_eq!(adl_score(100, 0).unwrap(), None);
    assert_eq!(adl_score(100, -1).unwrap(), None);
    assert_eq!(adl_score(0, 100).unwrap(), None);
    assert_eq!(adl_score(-5, 100).unwrap(), None);
}

#[test]
fn adl_score_fixture() {
    // Score 0.4: U 400 on equity 1,000 (e.g. U/PV 0.2 × PV/E 2).
    // Score 0.1: U 100 on equity 1,000 (U/PV 0.1 × PV/E 1).
    let high = adl_score(400 * USD_CASH, 1_000 * USD_CASH)
        .unwrap()
        .unwrap();
    let low = adl_score(100 * USD_CASH, 1_000 * USD_CASH)
        .unwrap()
        .unwrap();
    assert_eq!(high, 400_000_000_000);
    assert_eq!(low, 100_000_000_000);
    let a = AdlRank {
        score: high,
        trader_account: key(9),
    };
    let b = AdlRank {
        score: low,
        trader_account: key(1),
    };
    assert!(a < b, "0.4 ranks before 0.1 whatever the keys");
    let mut v = vec![b, a];
    v.sort();
    assert_eq!(v, vec![a, b]);
}

#[test]
fn adl_score_tie_by_key() {
    let a = AdlRank {
        score: 7,
        trader_account: key(1),
    };
    let b = AdlRank {
        score: 7,
        trader_account: key(2),
    };
    assert!(a < b);
    check_adl_order(Some(a), b).unwrap();
    is_err(check_adl_order(Some(b), a), LiquidationError::AdlOrder);
}

#[test]
fn adl_order_enforced() {
    let first = AdlRank {
        score: 400,
        trader_account: key(5),
    };
    let next = AdlRank {
        score: 100,
        trader_account: key(1),
    };
    check_adl_order(None, first).unwrap();
    check_adl_order(Some(first), next).unwrap();
    // Going back up the ranking.
    is_err(
        check_adl_order(Some(next), first),
        LiquidationError::AdlOrder,
    );
    // The same (score, key) again is refused: strict order.
    is_err(
        check_adl_order(Some(next), next),
        LiquidationError::AdlOrder,
    );
    is_err(
        check_adl_order(Some(first), first),
        LiquidationError::AdlOrder,
    );
}

#[test]
fn adl_score_saturates() {
    assert_eq!(adl_score(i128::MAX, 1).unwrap(), Some(u128::MAX));
    assert_eq!(adl_score(1, i128::MAX).unwrap(), Some(0));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]
    #[test]
    fn prop_adl_rank_total(
        ua in ei128(), ea in ei128(), ub in ei128(), eb in ei128(),
        uc in ei128(), ec in ei128(), ka in key_bytes(), kb in key_bytes(), kc in key_bytes(),
    ) {
        let rank = |u: i128, e: i128, k: [u8; 32]| adl_score(u, e).unwrap().map(|score| AdlRank { score, trader_account: Pubkey::new_from_array(k) });
        let (a, b, c) = (rank(ua, ea, ka), rank(ub, eb, kb), rank(uc, ec, kc));
        if let (Some(a), Some(b), Some(c)) = (a, b, c) {
            // Antisymmetric and total.
            prop_assert_eq!(a.cmp(&b), b.cmp(&a).reverse());
            prop_assert!(a.cmp(&b) != std::cmp::Ordering::Equal || a == b);
            // Transitive.
            if a <= b && b <= c { prop_assert!(a <= c); }
            // Higher score always first.
            if a.score > b.score { prop_assert!(a < b); }
            // Order check agrees with the ranking.
            prop_assert_eq!(check_adl_order(Some(a), b).is_ok(), b > a);
            prop_assert!(check_adl_order(Some(a), a).is_err());
        }
        // Monotone in U at fixed equity.
        if ea > 0 && ua > 0 && ub > ua {
            prop_assert!(adl_score(ub, ea).unwrap() >= adl_score(ua, ea).unwrap());
        }
    }
}

// ── Repay ──

fn repay(
    debt: u128,
    repayable: u128,
    deficit: u128,
    equity: i128,
    target: u128,
    recognition: u8,
) -> Result<u64> {
    liquidation_repay(&RepayInputs {
        debt,
        repayable,
        deficit,
        equity,
        target,
        recognition,
    })
}

#[test]
fn repay_zero_cases() {
    // No debt.
    assert_eq!(
        repay(0, 100, 0, 0, 0, COLLATERAL_RECOGNITION_OFF).unwrap(),
        0
    );
    // Cash at or below the pending loss.
    assert_eq!(
        repayable_atoms(100 * ATOM, 100 * ATOM as u128, 0).unwrap(),
        0
    );
    assert_eq!(
        repayable_atoms(100 * ATOM, 200 * ATOM as u128, 0).unwrap(),
        0
    );
    // Kept above cash.
    assert_eq!(
        repayable_atoms(100 * ATOM, 0, 101 * ATOM as u128).unwrap(),
        0
    );
    // Negative cash.
    assert_eq!(repayable_atoms(-5, 0, 0).unwrap(), 0);
    // One cash unit short of an atom: 0 (rounded down).
    assert_eq!(repayable_atoms(ATOM - 1, 0, 0).unwrap(), 0);
    // Kept: unrealized loss plus target while open, 0 when flat.
    assert_eq!(kept_cash(-30, 50, false).unwrap(), 80);
    assert_eq!(kept_cash(30, 50, false).unwrap(), 50);
    assert_eq!(kept_cash(-30, 50, true).unwrap(), 0);
    is_err(
        kept_cash(i128::MIN, u128::MAX, false),
        VegaError::MathOverflow,
    );
}

#[test]
fn repay_recognition_off() {
    let repayable = repayable_atoms(100 * ATOM, 0, kept_cash(0, 0, true).unwrap()).unwrap();
    assert_eq!(repayable, 100);
    assert_eq!(
        repay(60, repayable, 0, 0, 0, COLLATERAL_RECOGNITION_OFF).unwrap(),
        60
    );
    // Equity unchanged: cash and debt fall by 60 together (cash − debt before
    // and after: 40).
    assert_eq!((100 - 60) - (60 - 60), 100 - 60);
}

#[test]
fn repay_headroom_line_capped() {
    let target = 1_000 * ATOM as u128;
    let equity = target as i128 + 5 * ATOM;
    assert_eq!(
        repay(
            100,
            100,
            10,
            equity,
            target,
            COLLATERAL_RECOGNITION_LINE_CAPPED
        )
        .unwrap(),
        15
    );
    // Equity after: deficit repaid leaves it, the other 5 atoms lower it: at the target.
    let after = equity - (15 - 10) * ATOM;
    assert_eq!(after, target as i128);
    // A fraction of an atom of headroom does not count (rounded down).
    assert_eq!(
        repay(
            100,
            100,
            10,
            equity - 1,
            target,
            COLLATERAL_RECOGNITION_LINE_CAPPED
        )
        .unwrap(),
        14
    );
    // Below the target: the deficit only.
    assert_eq!(
        repay(100, 100, 10, 5, target, COLLATERAL_RECOGNITION_LINE_CAPPED).unwrap(),
        10
    );
    assert_eq!(
        repay(100, 100, 10, -5, target, COLLATERAL_RECOGNITION_LINE_CAPPED).unwrap(),
        10
    );
}

#[test]
fn repay_large_debt() {
    let debt = u128::from(u64::MAX) + 1; // interest rounded up past u64
    let repayable = repayable_atoms(i128::from(u64::MAX) * ATOM, 0, 0).unwrap();
    let pay = repay(debt, repayable, 0, 0, 0, COLLATERAL_RECOGNITION_OFF).unwrap();
    assert_eq!(u128::from(pay), repayable);
    // Repayable cash itself past u64: refused as overflow, never truncated.
    let huge = repayable_atoms(i128::MAX, 0, 0).unwrap();
    is_err(
        repay(u128::MAX, huge, 0, 0, 0, COLLATERAL_RECOGNITION_OFF),
        VegaError::MathOverflow,
    );
    is_err(
        repay(
            1,
            1,
            u128::MAX,
            i128::MAX,
            0,
            COLLATERAL_RECOGNITION_LINE_CAPPED,
        ),
        VegaError::MathOverflow,
    );
}

#[test]
fn repay_bad_recognition() {
    is_err(
        repay(1, 1, 0, 0, 0, 2),
        CreditLineError::InvalidCreditLineSettings,
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(3_000))]
    #[test]
    fn prop_repay_bounds(
        debt in edged_range!(0u128, 1u128 << 70), cash in ei128_in(-(1i128 << 100), 1i128 << 100),
        loss in edged_range!(0u128, 1u128 << 100), kept in edged_range!(0u128, 1u128 << 100),
        deficit in edged_range!(0u128, 1u128 << 70), equity in ei128_in(-(1i128 << 100), 1i128 << 100),
        target in edged_range!(0u128, 1u128 << 100), capped in any::<bool>(),
    ) {
        let repayable = repayable_atoms(cash, loss, kept).unwrap();
        let recognition = if capped { COLLATERAL_RECOGNITION_LINE_CAPPED } else { COLLATERAL_RECOGNITION_OFF };
        let r = RepayInputs { debt, repayable, deficit, equity, target, recognition };
        match liquidation_repay(&r) {
            Ok(pay) => {
                let pay = u128::from(pay);
                prop_assert!(pay <= debt && pay <= repayable);
                // Never more than the cash left after losses and the kept amount.
                prop_assert!(pay * 1_000_000 <= (cash.max(0) as u128).saturating_sub(loss).saturating_sub(kept));
                if capped {
                    // Equity after = equity − (pay − deficit)⁺ atoms: never below the
                    // target unless only deficit was repaid.
                    let beyond = pay.saturating_sub(deficit) as i128 * ATOM;
                    prop_assert!(pay <= deficit || equity - beyond >= target as i128);
                }
            }
            Err(e) => prop_assert_eq!(e, VegaError::MathOverflow.into()),
        }
    }
}

// ── Sale target ──

#[test]
fn sale_target_zero() {
    for kind in [
        LotKind::ForcedUncoveredLoss,
        LotKind::ForcedLiquidation,
        LotKind::Voluntary,
    ] {
        assert_eq!(
            sale_target(0, 0, 200, 100, kind).unwrap(),
            SaleTarget::default()
        );
    }
}

#[test]
fn sale_target_worked_example() {
    let s = sale_target(100, 0, 200, 0, LotKind::ForcedUncoveredLoss).unwrap();
    assert_eq!(
        s,
        SaleTarget {
            target: 102,
            liquidation_fee: 2,
            auction_fee: 0
        }
    );
    let s = sale_target(60, 40, 200, 100, LotKind::ForcedLiquidation).unwrap();
    assert_eq!(
        s,
        SaleTarget {
            target: 103,
            liquidation_fee: 2,
            auction_fee: 1
        }
    );
}

#[test]
fn sale_fee_rounds_up() {
    let s = sale_target(1, 0, 1, 1, LotKind::ForcedLiquidation).unwrap();
    assert_eq!(
        s,
        SaleTarget {
            target: 3,
            liquidation_fee: 1,
            auction_fee: 1
        }
    );
    // Exact: 10,000 × 1 bps = 1.
    assert_eq!(
        sale_target(10_000, 0, 1, 0, LotKind::ForcedLiquidation)
            .unwrap()
            .liquidation_fee,
        1
    );
    assert_eq!(
        sale_target(10_001, 0, 1, 0, LotKind::ForcedLiquidation)
            .unwrap()
            .liquidation_fee,
        2
    );
}

#[test]
fn sale_fee_voluntary_zero() {
    let s = sale_target(100, 50, 200, 100, LotKind::Voluntary).unwrap();
    assert_eq!(
        s,
        SaleTarget {
            target: 150,
            liquidation_fee: 0,
            auction_fee: 0
        }
    );
    is_err(
        sale_target(1, 0, 10_001, 0, LotKind::ForcedLiquidation),
        LiquidationError::PolicyValueInvalid,
    );
    is_err(
        sale_target(1, 0, 0, 10_001, LotKind::Voluntary),
        LiquidationError::PolicyValueInvalid,
    );
}

#[test]
fn sale_target_overflow() {
    is_err(
        sale_target(u64::MAX, 1, 0, 0, LotKind::ForcedLiquidation),
        VegaError::MathOverflow,
    );
    is_err(
        sale_target(u64::MAX, 0, 1, 0, LotKind::ForcedLiquidation),
        VegaError::MathOverflow,
    );
    assert_eq!(
        sale_target(u64::MAX, 0, 0, 0, LotKind::ForcedLiquidation)
            .unwrap()
            .target,
        u64::MAX
    );
}

// ── Weekly window ──

const W_START: u32 = DEFAULT_WEEKLY_WINDOW_START;
const W_END: u32 = DEFAULT_WEEKLY_WINDOW_END;
const DELAY: u32 = DEFAULT_REOPEN_DELAY_SECS;

fn session(t: i64) -> Session {
    weekly_session(t, W_START, W_END, DELAY).unwrap()
}

#[test]
fn window_start_boundary() {
    let fri_21 = monday(4 * DAY + 21 * HOUR);
    assert_eq!(session(fri_21 - 1), Session::Open);
    assert_eq!(session(fri_21), Session::Window);
    assert_eq!(seconds_into_week(monday(0)).unwrap(), 0);
}

#[test]
fn window_end_and_reopen() {
    let sun_23 = monday(6 * DAY + 23 * HOUR);
    assert_eq!(session(sun_23 - 1), Session::Window);
    assert_eq!(session(sun_23), Session::ReopenDelay);
    assert_eq!(session(sun_23 + 299), Session::ReopenDelay);
    assert_eq!(session(sun_23 + 300), Session::Open);
    // With no delay it opens at once.
    assert_eq!(
        weekly_session(sun_23, W_START, W_END, 0).unwrap(),
        Session::Open
    );
}

/// The ET rule: closed Fri 17:00 ET to Sun 18:00 ET, then a 5-minute delay.
fn et_closed(t: i64, utc_offset_hours: i64) -> bool {
    let local =
        (seconds_into_week(t).unwrap() as i64 + utc_offset_hours * HOUR).rem_euclid(7 * DAY);
    let (start, end) = (4 * DAY + 17 * HOUR, 6 * DAY + 18 * HOUR + 300);
    local >= start && local < end
}

#[test]
fn window_wrap_and_dst() {
    // Every minute of a week: whenever the ET rule (EDT or EST) is closed or
    // in its delay, the default window is not open.
    for m in 0..(7 * DAY / 60) {
        let t = monday(m * 60);
        if et_closed(t, -4) || et_closed(t, -5) {
            assert_ne!(session(t), Session::Open, "minute {m}");
        }
    }
    // A window wrapping the week: Sun 22:00 → Mon 02:00, delay 300.
    let (s, e) = ((6 * DAY + 22 * HOUR) as u32, (2 * HOUR) as u32);
    assert_eq!(
        weekly_session(monday(6 * DAY + 22 * HOUR - 1), s, e, 300).unwrap(),
        Session::Open
    );
    assert_eq!(
        weekly_session(monday(6 * DAY + 23 * HOUR), s, e, 300).unwrap(),
        Session::Window
    );
    assert_eq!(
        weekly_session(monday(7 * DAY), s, e, 300).unwrap(),
        Session::Window
    );
    assert_eq!(
        weekly_session(monday(2 * HOUR - 1), s, e, 300).unwrap(),
        Session::Window
    );
    assert_eq!(
        weekly_session(monday(2 * HOUR), s, e, 300).unwrap(),
        Session::ReopenDelay
    );
    assert_eq!(
        weekly_session(monday(2 * HOUR + 300), s, e, 300).unwrap(),
        Session::Open
    );
    // A delay that wraps the week boundary: window ends Sun 23:59:00, delay 300.
    let end = (7 * DAY - 60) as u32;
    assert_eq!(
        weekly_session(monday(7 * DAY + 100), W_START, end, 300).unwrap(),
        Session::ReopenDelay
    );
    assert_eq!(
        weekly_session(monday(7 * DAY + 240), W_START, end, 300).unwrap(),
        Session::Open
    );
}

#[test]
fn window_input_errors() {
    is_err(
        weekly_session(0, 5, 5, 0),
        LiquidationError::PolicyValueInvalid,
    );
    is_err(
        weekly_session(0, SECONDS_PER_WEEK, 5, 0),
        LiquidationError::PolicyValueInvalid,
    );
    is_err(
        weekly_session(0, 5, SECONDS_PER_WEEK, 0),
        LiquidationError::PolicyValueInvalid,
    );
    is_err(
        weekly_session(0, 5, 6, MAX_REOPEN_DELAY_SECS + 1),
        LiquidationError::PolicyValueInvalid,
    );
    // Before the Unix epoch and at the extremes: Euclidean, no panic.
    assert_eq!(seconds_into_week(-1).unwrap(), 3 * 86_400 - 1);
    seconds_into_week(i64::MIN).unwrap();
    seconds_into_week(i64::MAX).unwrap();
    // 1970-01-01 00:00 was Thursday 00:00.
    assert_eq!(seconds_into_week(0).unwrap(), 3 * 86_400);
}

// ── Budget, fees, insurance, waterfall ──

#[test]
fn budget_with_carry() {
    assert_eq!(
        event_budget(1_000, 2_000, 5_000, CARRIED_BUDGET_NONE).unwrap(),
        200
    );
    assert_eq!(event_budget(1_000, 2_000, 5_000, 0).unwrap(), 0);
    assert_eq!(event_budget(1_000, 2_000, 5_000, 150).unwrap(), 150);
    assert_eq!(event_budget(1_000, 2_000, 5_000, 250).unwrap(), 200);
    // The smaller share applies; rounded down.
    assert_eq!(
        event_budget(999, 5_000, 1_000, CARRIED_BUDGET_NONE).unwrap(),
        99
    );
    assert_eq!(
        event_budget(u64::MAX, 10_000, 10_000, CARRIED_BUDGET_NONE).unwrap(),
        u64::MAX
    );
    is_err(
        event_budget(1, 10_001, 1, 0),
        LiquidationError::PolicyValueInvalid,
    );
    is_err(
        event_budget(1, 1, 10_001, 0),
        LiquidationError::PolicyValueInvalid,
    );
}

#[test]
fn fill_fee_worked_example_and_cap() {
    // A 0.25 BTC fill at $91,800, 1%: $229.50, equity after ample.
    let f = liquidation_fill_fee(BTC / 4, 91_800 * 1_000_000, 100, 3_950 * USD_CASH).unwrap();
    assert_eq!(
        f,
        FillFee {
            nominal: 229_500_000,
            charged: 229_500_000,
            waived: 0
        }
    );
    // Fee-cap example: 0.1 BTC at $90,050, equity $5: nominal 90.05, charged 5.
    let f = liquidation_fill_fee(BTC / 10, 90_050 * 1_000_000, 100, 5 * USD_CASH).unwrap();
    assert_eq!(
        f,
        FillFee {
            nominal: 90_050_000,
            charged: 5_000_000,
            waived: 85_050_000
        }
    );
    // One cash unit of fee: one atom (up).
    assert_eq!(
        liquidation_fill_fee(1, 1, 10_000, i128::MAX)
            .unwrap()
            .nominal,
        1
    );
    // Equity ≤ 0: nothing charged.
    let f = liquidation_fill_fee(BTC, 1_000_000, 100, -1).unwrap();
    assert_eq!((f.charged, f.waived), (0, f.nominal));
    // Below an atom of equity: nothing charged (cap rounded down).
    assert_eq!(
        liquidation_fill_fee(BTC, 1_000_000, 100, ATOM - 1)
            .unwrap()
            .charged,
        0
    );
    is_err(
        liquidation_fill_fee(1, 1, 10_001, 0),
        LiquidationError::PolicyValueInvalid,
    );
    is_err(
        liquidation_fill_fee(u64::MAX, u64::MAX, 10_000, 0),
        VegaError::MathOverflow,
    );
}

#[test]
fn waterfall_order() {
    let s = LossSources {
        own_gain: 10,
        line: 20,
        sale: 30,
        insurance: 40,
        loss_adl: 50,
    };
    assert_eq!(
        cover_loss_in_order(45, s).unwrap(),
        LossCover {
            own_gain: 10,
            line: 20,
            sale: 15,
            insurance: 0,
            loss_adl: 0,
            residual: 0
        }
    );
    assert_eq!(
        cover_loss_in_order(200, s).unwrap(),
        LossCover {
            own_gain: 10,
            line: 20,
            sale: 30,
            insurance: 40,
            loss_adl: 50,
            residual: 50
        }
    );
    assert_eq!(cover_loss_in_order(0, s).unwrap(), LossCover::default());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]
    #[test]
    fn prop_round_and_fee_invariants(
        (lot, depth) in lot_and_around(), share in edged_range!(1u16, 10_000u16), demand in eu64(),
        fills in prop::collection::vec(edged_range!(1u64, 999_999_999u64), 0..30),
        q in eu64(), price in eu64(), fee_bps in edged_range!(0u16, 10_000u16), equity in ei128(),
        loss in eu64(), src in (eu64(), eu64(), eu64(), eu64(), eu64()).prop_map(|(a, b, c, d, e)| [a, b, c, d, e]),
    ) {
        // Fills against one round's quota: the side never passes it, and the
        // round's outcome follows the fill total.
        let quota = side_quota(demand, depth, share, 0, 1, lot).unwrap();
        prop_assert!(quota <= demand && u128::from(quota) <= u128::from(depth) * u128::from(share) / 10_000);
        let mut filled = 0u64;
        for f in fills {
            if let Ok(after) = admit_round_fill(filled, quota, f) { filled = after; }
        }
        prop_assert!(filled <= quota);
        let s = close_round_side(SideStreak::default(), quota, filled, lot, 1, 0).unwrap();
        if quota >= lot && filled > 0 { prop_assert_eq!(s, SideStreak::default()); }
        if quota >= lot && filled == 0 { prop_assert_eq!(s.fail_streak, 1); }
        if quota < lot { prop_assert_eq!(s, SideStreak::default()); }
        // Fee totals balance.
        if let Ok(f) = liquidation_fill_fee(q, price, fee_bps, equity) {
            prop_assert_eq!(f.charged + f.waived, f.nominal);
            prop_assert!(u128::from(f.charged) * 1_000_000 <= equity.max(0) as u128);
        }
        // The waterfall covers each unit of loss once, in order.
        let s = LossSources { own_gain: src[0], line: src[1], sale: src[2], insurance: src[3], loss_adl: src[4] };
        let c = cover_loss_in_order(loss, s).unwrap();
        let parts = [c.own_gain, c.line, c.sale, c.insurance, c.loss_adl];
        let sum: u128 = parts.iter().map(|p| u128::from(*p)).sum::<u128>() + u128::from(c.residual);
        prop_assert_eq!(sum, u128::from(loss));
        for i in 0..5 {
            prop_assert!(parts[i] <= src[i]);
            // A later source is used only once every earlier one is spent.
            if i + 1 < 5 && parts[i] < src[i] { prop_assert!(parts[i + 1..].iter().all(|p| *p == 0)); }
        }
        if c.residual > 0 { prop_assert_eq!(parts, src); }
    }

    #[test]
    fn prop_no_panic_full_domain(
        a in eu64(), b in eu64(), c in eu64(), d in eu64(), e in eu64(),
        bps in eu16(), bps2 in eu16(), i in ei128(), j in ei128(), u in eu128(),
        long in any::<bool>(), now in ei64(), s in eu32(), t in eu32(), dl in eu32(),
        events in arb_events_keyed(false),
    ) {
        // Every function returns Ok or a defined error over its whole domain.
        let side = if long { VictimSide::Long } else { VictimSide::Short };
        let _ = liquidation_target(u, u.wrapping_add(u128::from(a)), bps);
        let _ = side_quota(a, b, bps, c, d, e);
        let _ = fair_shares(a, d, &events);
        prop_assert!(next_rounds_waited(s as u8, long).is_ok());
        let _ = in_fair_phase(now, i64::from(s), i64::from(t));
        let _ = close_round_side(SideStreak { fail_streak: s, streak_start_seq: a, streak_start_ts: now }, b, c, d, e, now);
        let _ = next_round_seq(a, [b, c], d);
        let _ = failed_seen(a, SideStreak { fail_streak: s, streak_start_seq: b, streak_start_ts: now }, c);
        let _ = position_adl_due(SideStreak { fail_streak: s, streak_start_seq: b, streak_start_ts: now }, a, t, dl, now);
        let _ = bankruptcy_price(side, i, a, b);
        let _ = insurance_allowance(a, b, c, d);
        let _ = slippage_bound(side, a, bps);
        let _ = price_bound(side, a, bps, i, u);
        let _ = reservation_past_bankruptcy(side, i, a, b);
        let _ = adl_score(i, j);
        let _ = kept_cash(i, u, long);
        let _ = repayable_atoms(i, u, u128::from(a));
        let _ = liquidation_repay(&RepayInputs { debt: u, repayable: u128::from(a), deficit: u128::from(b), equity: i, target: u, recognition: (bps % 3) as u8 });
        let _ = sale_target(a, b, bps, bps2, LotKind::ForcedLiquidation);
        let _ = liquidation_fill_fee(a, b, bps, i);
        let _ = event_budget(a, bps, bps2, b);
        let _ = check_price_bound(side, a, price_bound(side, b, bps, i, u).unwrap_or(None));
        let _ = fair_part(a, d, u, b);
        let _ = fair_leftover_lots(a, d, u);
        let mut st = FairAllocation { leftover_lots: e, demand_seen: u128::from(c), parts_total: u128::from(b), parts_seen: u128::from(c), last: events.first().copied() };
        let _ = st.finish(u);
        let _ = fair_shares_chunk(a, d, u, &events, &mut st);
        let _ = weekly_session(now, s, t, dl);
    }
}

#[test]
fn adl_taken_released_on_each_close() {
    assert_eq!(adl_taken_released(0, 10, 0).unwrap(), 0, "nothing recorded");
    assert_eq!(adl_taken_released(100, 10, 0).unwrap(), 100, "full close");
    assert_eq!(adl_taken_released(100, 10, -2).unwrap(), 100, "flip");
    assert_eq!(adl_taken_released(100, -10, 3).unwrap(), 100, "flip of a short");
    assert_eq!(adl_taken_released(100, 10, 12).unwrap(), 0, "increase");
    assert_eq!(adl_taken_released(100, 10, 10).unwrap(), 0, "no change");
    assert_eq!(adl_taken_released(100, 10, 7).unwrap(), 30, "three tenths");
    // Rounded down: the residue stays with the remaining size.
    assert_eq!(adl_taken_released(10, 3, 2).unwrap(), 3, "10 × 1/3 = 3.33 → 3");
    assert_eq!(adl_taken_released(1, 3, 1).unwrap(), 0, "1 × 2/3 → 0; the atom stays");
    assert_eq!(adl_taken_released(u64::MAX, i128::MAX, 1).unwrap(), u64::MAX - 1, "extremes: u128 maths");
}

#[test]
fn adl_profit_cap_and_shift() {
    const ATOM: i128 = 1_000_000_000_000;
    assert_eq!(atoms_floor(-5).unwrap(), 0);
    assert_eq!(atoms_floor(ATOM - 1).unwrap(), 0, "below one atom");
    assert_eq!(atoms_floor(2 * ATOM - 1).unwrap(), 1, "rounded down");
    assert!(atoms_floor(i128::MAX).is_err(), "past u64");
    // Profit 90, equity 100, MM 50: at most 50 keeps the winner at MM.
    assert_eq!(loss_adl_cap(90 * ATOM, 100 * ATOM, 50 * ATOM as u128).unwrap(), 50);
    assert_eq!(loss_adl_cap(30 * ATOM, 100 * ATOM, 50 * ATOM as u128).unwrap(), 30);
    assert_eq!(loss_adl_cap(30 * ATOM, 40 * ATOM, 50 * ATOM as u128).unwrap(), 0, "already below MM");
    assert_eq!(loss_adl_basis_shift(3).unwrap(), 3_000_000);
    assert_eq!(loss_adl_basis_shift(u64::MAX).unwrap(), i128::from(u64::MAX) * 1_000_000);
    assert_eq!(equity_with_leg_at(0, 2, 110, 100).unwrap(), 20_000_000);
}

#[test]
fn position_upnl_counts_funding_owed() {
    // Long 2 at 100 (basis 200), mark 110: +20 cash units = 20 × 10^6 exact;
    // the index rose 3 since entry: owes 2 × 3 exact.
    assert_eq!(position_upnl(2, 200, 110, 5, 2).unwrap(), 20_000_000 - 6);
    // Short 2 at 100 (basis −200), mark 90: +20; owes −6 (receives).
    assert_eq!(position_upnl(-2, -200, 90, 5, 2).unwrap(), 20_000_000 + 6);
    assert!(position_upnl(i128::MAX, 0, 2, 0, 0).is_err());
}

/// Fills of a victim already past bankruptcy, each at the mark: budget 100,
/// equity −30, four fills of half a unit (the case that showed the double
/// count). With the earlier reservations added back to the equity, the
/// first fill reserves the 30 of bad debt and the others nothing, and all
/// four are inside the bound. From the equity alone each fill would reserve
/// the 30 again and the fourth would be refused (90 of 100 reserved).
#[test]
fn consecutive_fills_reserve_earlier_bad_debt_once() {
    let mark = 1_000_000u64;
    let q = 500_000u64;
    let budget = 100_000_000u64; // 100 USDaf
    let equity = -30 * USD_CASH;
    let fill = |reserved: u64, add_back: bool| -> Result<u64> {
        let e = if add_back {
            equity_before_reservations(equity, reserved)?
        } else {
            equity
        };
        let pbk = bankruptcy_price(VictimSide::Long, e, mark, q)?;
        let allowance = insurance_allowance(budget, 0, reserved, q)?;
        let bound = price_bound(VictimSide::Long, mark, 100, pbk, allowance)?;
        check_price_bound(VictimSide::Long, mark, bound)?;
        reservation_past_bankruptcy(VictimSide::Long, pbk, mark, q)
    };
    let mut reserved = 0u64;
    let mut each = vec![];
    for _ in 0..4 {
        let r = fill(reserved, true).unwrap();
        each.push(r);
        reserved += r;
    }
    assert_eq!(each, vec![30_000_000, 0, 0, 0]);
    assert_eq!(reserved, 30_000_000, "the real bad debt, once");
    // Without the add-back: 30 per fill, the fourth past the budget.
    let mut reserved = 0u64;
    for _ in 0..3 {
        reserved += fill(reserved, false).unwrap();
    }
    assert_eq!(reserved, 90_000_000);
    is_err(fill(reserved, false), LiquidationError::PriceBound);
}

/// One fill of a victim in a sequence: the bound and the reservation as
/// `liquidation_fill` computes them (the earlier reservations added back to
/// the equity), then the victim's equity at the fill's mark after it.
/// Returns (reserved by this fill, equity after it).
fn model_fill(
    side: VictimSide,
    equity: i128,
    reserved: u64,
    budget: u64,
    mark: u64,
    price: u64,
    q: u64,
) -> Result<(u64, i128)> {
    let pbk = bankruptcy_price(side, equity_before_reservations(equity, reserved)?, mark, q)?;
    let allowance = insurance_allowance(budget, 0, reserved, q)?;
    let bound = price_bound(side, mark, 9_000, pbk, allowance)?;
    check_price_bound(side, price, bound)?;
    let r = reservation_past_bankruptcy(side, pbk, price, q)?;
    // Closing q at `price` instead of the mark realizes the difference.
    let gap = i128::from(price) - i128::from(mark);
    let realized = match side {
        VictimSide::Long => gap,
        VictimSide::Short => -gap,
    } * i128::from(q);
    Ok((r, equity + realized))
}

/// Runs `steps` (mark, fill price) of `q` each from `equity` at the first
/// mark, moving the open position's value with the mark between fills, and
/// checks after every fill that the reservations cover the victim's bad
/// debt (`equity + reserved >= 0`) and stay inside the budget. Returns the
/// total reserved and the final equity (the position closed).
fn run_fills(side: VictimSide, mut equity: i128, budget: u64, q: u64, steps: &[(u64, u64)]) -> (u64, i128) {
    let mut open = i128::from(q) * steps.len() as i128;
    let mut reserved = 0u64;
    let mut mark = steps[0].0;
    for &(m, price) in steps {
        // The mark moved: the open position is revalued (against a long
        // when it falls, against a short when it rises).
        let moved = (i128::from(m) - i128::from(mark)) * open;
        equity += match side {
            VictimSide::Long => moved,
            VictimSide::Short => -moved,
        };
        mark = m;
        let (r, after) = model_fill(side, equity, reserved, budget, mark, price, q).unwrap();
        reserved += r;
        equity = after;
        open -= i128::from(q);
        assert!(
            equity + i128::from(reserved) * CASH_PER_ATOM as i128 >= 0,
            "the reservations cover the bad debt after each fill"
        );
        assert!(reserved <= budget, "inside the budget");
    }
    assert_eq!(open, 0, "the position is closed");
    (reserved, equity)
}

fn bad_debt_atoms(equity: i128) -> u64 {
    if equity >= 0 {
        return 0;
    }
    u64::try_from(equity.unsigned_abs().div_ceil(CASH_PER_ATOM)).unwrap()
}

/// A fill below the bankruptcy price, then a fill at the mark: the first
/// reserves exactly the bad debt it realizes past bankruptcy (10 from the
/// start plus 0.25 the low price adds), the second nothing; the total is the
/// final bad debt exactly.
#[test]
fn a_fill_below_bankruptcy_then_another_reserves_the_bad_debt_once() {
    let q = 500_000u64;
    let budget = 100_000_000u64;
    let (reserved, equity) = run_fills(VictimSide::Long, -10 * USD_CASH, budget, q, &[(1_000_000, 500_000), (1_000_000, 1_000_000)]);
    assert_eq!(reserved, 10_250_000);
    assert_eq!(bad_debt_atoms(equity), 10_250_000, "reserved = the final bad debt");
    let (reserved, equity) = run_fills(VictimSide::Short, -10 * USD_CASH, budget, q, &[(1_000_000, 1_500_000), (1_000_000, 1_000_000)]);
    assert_eq!((reserved, bad_debt_atoms(equity)), (10_250_000, 10_250_000), "the short mirror");
}

/// The mark moves against the victim between fills: the bad debt the move
/// adds is reserved by the next fill, the earlier reservations are not
/// reserved again, and the total covers the final bad debt without passing
/// the budget.
#[test]
fn a_mark_move_between_fills_is_reserved_by_the_next_fill() {
    let q = 500_000u64;
    let budget = 100_000_000u64;
    // Long: at the mark, the mark falls 10%, a fill below it, the mark
    // falls again, a fill at it.
    let steps = [(1_000_000, 1_000_000), (900_000, 850_000), (800_000, 800_000)];
    let (reserved, equity) = run_fills(VictimSide::Long, -5 * USD_CASH, budget, q, &steps);
    // -5 at the start; -0.1 by the first fall (1.0 open); -0.025 by the
    // second fill; -0.05 by the second fall (0.5 open).
    assert_eq!(equity, -5 * USD_CASH - 100_000_000_000 - 25_000_000_000 - 50_000_000_000);
    assert_eq!(bad_debt_atoms(equity), 5_175_000);
    assert_eq!(reserved, 5_175_000, "every part of the bad debt reserved once");
    // Short: the mark rises against it.
    let steps = [(1_000_000, 1_000_000), (1_100_000, 1_150_000), (1_200_000, 1_200_000)];
    let (reserved, equity) = run_fills(VictimSide::Short, -5 * USD_CASH, budget, q, &steps);
    assert_eq!((reserved, bad_debt_atoms(equity)), (5_175_000, 5_175_000));
    // Sweep: several fills, prices from the mark down to the slippage
    // band's edge, marks falling and rising; the invariant holds in each.
    for start in [-30 * USD_CASH, -1, 0, 3 * USD_CASH] {
        for drop in [0u64, 50_000, 200_000] {
            for below in [0u64, 1, 37_123, 100_000] {
                let steps: Vec<(u64, u64)> = (0..4u64)
                    .map(|k| {
                        let m = 1_000_000 - drop * k / 2 + if k == 3 { drop / 4 } else { 0 };
                        (m, m - below)
                    })
                    .collect();
                let (reserved, equity) = run_fills(VictimSide::Long, start, budget, q, &steps);
                assert!(reserved >= bad_debt_atoms(equity), "{start} {drop} {below}: covers the bad debt");
                assert!(reserved <= budget);
            }
        }
    }
}

#[test]
fn equity_before_reservations_adds_cash_units() {
    assert_eq!(equity_before_reservations(-30 * USD_CASH, 30_000_000).unwrap(), 0);
    assert_eq!(equity_before_reservations(5, 0).unwrap(), 5);
    assert_eq!(equity_before_reservations(-1, 1).unwrap(), 999_999);
    assert!(equity_before_reservations(i128::MAX, 1).is_err());
}

// ── Holds over a round ──

/// Brute force: some second of `[from, to)` is not open.
fn closed_somewhere(from: i64, to: i64, start: u32, end: u32, delay: u32) -> bool {
    (from..to).any(|t| weekly_session(t, start, end, delay).unwrap() != Session::Open)
}

#[test]
fn session_closed_between_edges() {
    let fri_21 = monday(4 * DAY + 21 * HOUR);
    let sun_23 = monday(6 * DAY + 23 * HOUR);
    let closed = |a: i64, b: i64| session_closed_between(a, b, W_START, W_END, DELAY).unwrap();
    // A round ending exactly at the window's start is open throughout; one
    // second more and it meets the window.
    assert!(!closed(fri_21 - 60, fri_21));
    assert!(closed(fri_21 - 60, fri_21 + 1));
    // Inside the reopen delay and at its end.
    assert!(closed(sun_23 + 299, sun_23 + 360));
    assert!(!closed(sun_23 + 300, sun_23 + 360));
    // A round spanning the whole window, and an empty or reversed range.
    assert!(closed(fri_21 - 1, sun_23 + 301));
    assert!(!closed(fri_21 + 10, fri_21 + 10));
    assert!(!closed(fri_21 + 10, fri_21 + 5));
    // A week or longer always meets the window.
    assert!(closed(monday(DAY), monday(DAY) + 7 * DAY));
    // A window wrapping the week (Sun 22:00 to Mon 02:00): a round across
    // Monday 00:00 meets it; one on Tuesday does not.
    let (s, e) = ((6 * DAY + 22 * HOUR) as u32, (2 * HOUR) as u32);
    assert!(session_closed_between(monday(7 * DAY - 10), monday(7 * DAY + 10), s, e, 300).unwrap());
    assert!(!session_closed_between(monday(DAY), monday(DAY + HOUR), s, e, 300).unwrap());
    // An invalid window refuses, as the live check does.
    is_err(session_closed_between(0, 10, 5, 5, 0), LiquidationError::PolicyValueInvalid);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]
    /// Clock maths agrees with checking every second, for rounds up to an
    /// hour anywhere in the week and any window up to three days with any
    /// delay up to a day.
    #[test]
    fn prop_session_closed_between_matches_brute_force(
        at in 0i64..(7 * DAY), len in 0i64..3_600, start in 0u32..604_800, window in 1u32..259_200, delay in 0u32..86_401,
    ) {
        let end = (start + window) % 604_800;
        let from = monday(at);
        prop_assert_eq!(
            session_closed_between(from, from + len, start, end, delay).unwrap(),
            closed_somewhere(from, from + len, start, end, delay)
        );
    }
}

fn holds() -> RoundHolds {
    RoundHolds {
        round_started_ts: 1_000,
        round_ends_ts: 1_060,
        global_unpaused_ts: 0,
        reduce_unpaused_ts: 0,
        status_changed_ts: 0,
        reopen_delay_secs: 300,
        window: None,
    }
}

#[test]
fn round_hold_reads_each_hold() {
    assert_eq!(round_hold(&holds()).unwrap(), None, "nothing");
    // Lifted at the round's start (before it opened, the same second): not
    // inside; one second later: inside or after.
    let h = RoundHolds { global_unpaused_ts: 1_000, ..holds() };
    assert_eq!(round_hold(&h).unwrap(), None);
    let h = RoundHolds { global_unpaused_ts: 1_001, ..holds() };
    assert_eq!(round_hold(&h).unwrap(), Some(VOID_GLOBAL_PAUSE));
    let h = RoundHolds { reduce_unpaused_ts: 5_000, ..holds() };
    assert_eq!(round_hold(&h).unwrap(), Some(VOID_REDUCE_PAUSE));
    // A status change whose reopen delay ended exactly at the start: not a
    // hold of this round; one second later it is.
    let h = RoundHolds { status_changed_ts: 700, ..holds() };
    assert_eq!(round_hold(&h).unwrap(), None);
    let h = RoundHolds { status_changed_ts: 701, ..holds() };
    assert_eq!(round_hold(&h).unwrap(), Some(VOID_MARKET_STATUS));
    let h = RoundHolds { status_changed_ts: i64::MAX, ..holds() };
    is_err(round_hold(&h), VegaError::MathOverflow);
    // The window: only where it applies.
    let fri_21 = monday(4 * DAY + 21 * HOUR);
    let at = RoundHolds { round_started_ts: fri_21 - 30, round_ends_ts: fri_21 + 30, ..holds() };
    assert_eq!(round_hold(&at).unwrap(), None, "a crypto row");
    let equity = RoundHolds { window: Some((W_START, W_END)), ..at };
    assert_eq!(round_hold(&equity).unwrap(), Some(VOID_SESSION));
    // The first hold found is reported.
    let all = RoundHolds { global_unpaused_ts: fri_21, reduce_unpaused_ts: fri_21, status_changed_ts: fri_21, ..equity };
    assert_eq!(round_hold(&all).unwrap(), Some(VOID_GLOBAL_PAUSE));
}
