use super::*;
use proptest::prelude::*;

const LOT: u64 = 10;

fn side_with(demands: &[u64]) -> Box<LiquidationMarketRound> {
    let mut r: Box<LiquidationMarketRound> = Box::new(bytemuck::Zeroable::zeroed());
    for (i, d) in demands.iter().enumerate() {
        r.sides[0].register(i as u64 + 1, *d).unwrap();
    }
    r
}

fn lots(side: &RoundSide, n: usize) -> Vec<u32> {
    (0..n).map(|i| side.records[i].fair_lots()).collect()
}

#[test]
fn allocation_rotates_leftover_lots() {
    let mut r = side_with(&[100, 100, 100]);
    let side = &mut r.sides[0];
    open_side(side, 0, 2 * LOT);
    let got = allocate_side(side, LOT).unwrap();
    // 2 lots split over three equal events: no pro-rata lot, two leftover
    // lots to the two oldest.
    assert_eq!(lots(side, 3), vec![1, 1, 0]);
    assert_eq!(got, Allocation { events: 3, leftover_lots: 2 });
    assert_eq!(side.records[2].rounds_waited, 1);
    // Next round the starved event comes first.
    open_side(side, 0, 2 * LOT);
    allocate_side(side, LOT).unwrap();
    assert_eq!(side.records[2].fair_lots(), 1);
    assert_eq!(side.records[2].rounds_waited, 0);
}

#[test]
fn allocation_never_sums_above_quota() {
    let mut r = side_with(&[10, 10, 10, 970]);
    let side = &mut r.sides[0];
    open_side(side, 0, 100);
    allocate_side(side, LOT).unwrap();
    // Pro rata 0, 0, 0, 9 lots; one leftover lot to the oldest.
    assert_eq!(lots(side, 4), vec![1, 0, 0, 9]);
    let sum: u32 = lots(side, 4).iter().sum();
    assert_eq!(u64::from(sum) * LOT, 100);
}

#[test]
fn allocation_after_an_event_left() {
    let mut r = side_with(&[100, 100, 100]);
    let side = &mut r.sides[0];
    open_side(side, 0, 60);
    // Event 2 closes between the open and the allocation: its record is freed.
    side.remove(1, 2, 100).unwrap();
    allocate_side(side, LOT).unwrap();
    assert_eq!(side.records[1], Default::default());
    // Parts over the demand at the open (300): 2 lots each; the remaining
    // 2 lots (the leaver's part) go one each as leftovers.
    assert_eq!(lots(side, 3), vec![3, 0, 3]);
}

#[test]
fn allocation_refuses_demand_above_the_side_total() {
    let mut r = side_with(&[100, 100]);
    let side = &mut r.sides[0];
    open_side(side, 0, 60);
    side.set_open_remaining_at_open_q(150);
    assert!(allocate_side(side, LOT).is_err());
}

#[test]
fn allocation_skips_records_joined_after_the_open() {
    let mut r = side_with(&[100]);
    let side = &mut r.sides[0];
    open_side(side, 0, 50);
    side.register(9, 100).unwrap();
    side.records[1].rounds_waited = 4;
    let got = allocate_side(side, LOT).unwrap();
    assert_eq!(got.events, 1);
    assert_eq!(lots(side, 2), vec![5, 0]);
    // Its wait is kept: it was not in this round's split.
    assert_eq!(side.records[1].rounds_waited, 4);
}

#[test]
fn close_previous_round_per_side() {
    let mut r = side_with(&[100]);
    let side = &mut r.sides[0];
    open_side(side, 0, 50);
    side.set_filled_q(0);
    close_side(side, LOT, 3, 1_000).unwrap();
    assert_eq!((side.fail_streak(), side.streak_start_seq(), side.streak_start_ts()), (1, 3, 1_000));
    // Any fill is progress: 40 of 50 ends the streak.
    open_side(side, 0, 50);
    side.set_filled_q(40);
    close_side(side, LOT, 4, 1_010).unwrap();
    assert_eq!(side.fail_streak(), 0);
    // A quota below one lot is neutral.
    side.set_fail_streak(2);
    side.set_quota_q(LOT - 1);
    side.set_filled_q(0);
    close_side(side, LOT, 5, 1_020).unwrap();
    assert_eq!(side.fail_streak(), 2);
}

#[test]
fn open_side_copies_the_demand_at_the_open() {
    let mut r = side_with(&[30, 70]);
    let side = &mut r.sides[0];
    side.records[0].set_fair_lots(9);
    side.records[0].set_filled_this_round(3);
    open_side(side, 1_000, 40);
    assert_eq!(side.open_remaining_at_open_q(), 100);
    assert_eq!(side.events_at_open(), 2);
    assert_eq!(side.records[0].remaining_at_open_q(), 30);
    assert_eq!((side.records[0].fair_lots(), side.records[0].filled_this_round()), (0, 0));
    assert_eq!((side.declared_depth_q(), side.quota_q(), side.filled_q()), (1_000, 40, 0));
}

proptest! {
    #[test]
    fn shares_never_pass_the_quota(
        demands in proptest::collection::vec(1u64..1_000_000, 1..128),
        quota_lots in 0u64..10_000,
    ) {
        let mut r = side_with(&demands);
        let side = &mut r.sides[0];
        let total: u64 = demands.iter().sum();
        let quota = (quota_lots * LOT).min(total - total % LOT);
        open_side(side, 0, quota);
        allocate_side(side, LOT).unwrap();
        let sum: u64 = (0..demands.len()).map(|i| u64::from(side.records[i].fair_lots()) * LOT).sum();
        prop_assert!(sum <= quota);
    }
}

proptest! {
    /// The in-place allocation equals the pure two-pass split of the
    /// liquidation maths when every event was counted at the open.
    #[test]
    fn allocation_equals_the_pure_split(
        demands in proptest::collection::vec(1u64..1_000_000, 1..128),
        waits in proptest::collection::vec(0u8..4, 128),
        quota_lots in 0u64..10_000,
    ) {
        use crate::math::liquidation::{fair_shares, FairEvent};
        let mut r = side_with(&demands);
        let side = &mut r.sides[0];
        for (i, w) in waits.iter().enumerate().take(demands.len()) {
            side.records[i].rounds_waited = *w;
        }
        let total: u64 = demands.iter().sum();
        let quota = (quota_lots * LOT).min(total - total % LOT);
        open_side(side, 0, quota);
        let events: Vec<FairEvent> = demands.iter().enumerate().map(|(i, d)| {
            let seq = i as u64 + 1;
            let mut key = [0u8; 32];
            key[..8].copy_from_slice(&seq.to_be_bytes());
            FairEvent {
                trader_account: Pubkey::new_from_array(key),
                start_slot: seq,
                rounds_waited: waits[i],
                remaining_at_round_start: *d,
                joined_after_open: false,
            }
        }).collect();
        let expected = fair_shares(quota, LOT, &events).unwrap();
        allocate_side(side, LOT).unwrap();
        for i in 0..demands.len() {
            prop_assert_eq!(u64::from(side.records[i].fair_lots()) * LOT, expected.shares[i]);
            // A round with less than one lot of quota changes no waits.
            let waited = if quota < LOT {
                waits[i]
            } else if expected.starved[i] {
                waits[i].saturating_add(1)
            } else {
                0
            };
            prop_assert_eq!(side.records[i].rounds_waited, waited);
        }
    }
}

#[test]
fn allocation_refuses_a_zero_lot() {
    let mut r = side_with(&[100]);
    let side = &mut r.sides[0];
    open_side(side, 0, 50);
    assert_eq!(
        allocate_side(side, 0).unwrap_err(),
        crate::errors::MarketRulesError::InvalidMarketRules.into()
    );
}

#[test]
fn a_zero_quota_round_starves_nobody() {
    let mut r = side_with(&[100, 100]);
    let side = &mut r.sides[0];
    side.records[0].rounds_waited = 3;
    open_side(side, 0, 0);
    allocate_side(side, LOT).unwrap();
    assert_eq!((side.records[0].rounds_waited, side.records[1].rounds_waited), (3, 0));
    assert_eq!(lots(side, 2), vec![0, 0]);
}

proptest! {
    /// u64-scale demands (the range the 128-bit form exists for), any quota
    /// up to the side total, and records removed after the open (an event
    /// that left, or demand without a record): the shares never pass the
    /// quota, at most one leftover lot goes to each active record, and with
    /// nothing removed the split equals the reference.
    #[test]
    fn allocation_at_u64_scale_and_below_the_side_total(
        demands in proptest::collection::vec(1u64..u64::MAX / 128, 1..128),
        quota_frac in 0u64..=10_000,
        lot in 1u64..1_000_000_000,
        removed in proptest::collection::vec(any::<bool>(), 128),
    ) {
        use crate::math::liquidation::{fair_shares, FairEvent};
        let mut r = side_with(&demands);
        let side = &mut r.sides[0];
        let total = u128::from(side.open_remaining_q());
        let quota = u64::try_from(total * u128::from(quota_frac) / 10_000).unwrap();
        let quota = quota - quota % lot;
        open_side(side, 0, quota);
        let any_removed = removed.iter().take(demands.len()).any(|x| *x);
        for (i, d) in demands.iter().enumerate() {
            if removed[i] {
                side.remove(i as u8, i as u64 + 1, *d).unwrap();
            }
        }
        // The side's demand at the open still counts the removed records.
        prop_assert_eq!(u128::from(side.open_remaining_at_open_q()), total);
        let got = allocate_side(side, lot).unwrap();
        let active = demands.len() - removed.iter().take(demands.len()).filter(|x| **x).count();
        prop_assert!(got.leftover_lots <= active as u64);
        let shares: Vec<u128> = (0..demands.len())
            .map(|i| u128::from(side.records[i].fair_lots()) * u128::from(lot))
            .collect();
        prop_assert!(shares.iter().sum::<u128>() <= u128::from(quota));
        let saturated = shares.iter().any(|s| *s == u128::from(u32::MAX) * u128::from(lot));
        if !any_removed && !saturated {
            let events: Vec<FairEvent> = demands.iter().enumerate().map(|(i, d)| {
                let seq = i as u64 + 1;
                let mut key = [0u8; 32];
                key[..8].copy_from_slice(&seq.to_be_bytes());
                FairEvent {
                    trader_account: Pubkey::new_from_array(key),
                    start_slot: seq,
                    rounds_waited: 0,
                    remaining_at_round_start: *d,
                    joined_after_open: false,
                }
            }).collect();
            let expected = fair_shares(quota, lot, &events).unwrap();
            for i in 0..demands.len() {
                prop_assert_eq!(shares[i], u128::from(expected.shares[i]));
            }
        }
    }
}

#[test]
fn a_share_above_u32_lots_saturates() {
    let mut r = side_with(&[u64::MAX / 4]);
    let side = &mut r.sides[0];
    open_side(side, 0, u64::MAX / 4);
    allocate_side(side, 1).unwrap();
    assert_eq!(side.records[0].fair_lots(), u32::MAX);
}
