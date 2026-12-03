use super::*;
use crate::state::liquidation_event::NO_DEMAND_SLOT;

#[test]
fn round_layout_pinned() {
    assert_eq!(DemandRecord::LEN, 34);
    assert_eq!(std::mem::size_of::<DemandRecord>(), 34);
    assert_eq!(RoundSide::HEADER_LEN, 64);
    assert_eq!(std::mem::size_of::<RoundSide>(), RoundSide::LEN);
    assert_eq!(LiquidationMarketRound::LEN, 8_964);
    assert_eq!(
        std::mem::size_of::<LiquidationMarketRound>() + 8,
        LiquidationMarketRound::LEN
    );
    assert_eq!(std::mem::align_of::<LiquidationMarketRound>(), 1);
    // Under the 10,240-byte limit for creating an account in one instruction.
    const { assert!(LiquidationMarketRound::LEN <= 10_240) };
}

#[test]
fn fields_round_trip_little_endian() {
    let mut r: LiquidationMarketRound = bytemuck::Zeroable::zeroed();
    r.set_round_seq(u64::MAX - 1);
    r.set_round_ends_ts(-5);
    r.set_market_index(0x0102);
    assert_eq!(r.round_seq(), u64::MAX - 1);
    assert_eq!(r.round_ends_ts(), -5);
    assert_eq!(r.market_index, [2, 1]);
    let side = &mut r.sides[1];
    side.set_open_events(u16::MAX);
    side.set_streak_start_ts(i64::MIN);
    assert_eq!(side.open_events(), u16::MAX);
    assert_eq!(side.streak_start_ts(), i64::MIN);
    let rec = &mut side.records[127];
    rec.set_fair_lots(7);
    rec.set_event_seq(42);
    assert_eq!((rec.fair_lots(), rec.event_seq()), (7, 42));
}

#[test]
fn free_record_and_full_table() {
    let mut r: LiquidationMarketRound = bytemuck::Zeroable::zeroed();
    let side = &mut r.sides[0];
    assert_eq!(side.free_record(), Some(0));
    for rec in side.records.iter_mut() {
        rec.live = 1;
    }
    // The 129th event finds no record; the table never refuses it.
    assert_eq!(side.free_record(), None);
    side.records[77].live = 0;
    assert_eq!(side.free_record(), Some(77));
}

#[test]
fn round_record_rounds_waited_saturates() {
    let mut rec = DemandRecord::default();
    rec.rounds_waited = u8::MAX;
    rec.rounds_waited =
        crate::math::liquidation::next_rounds_waited(rec.rounds_waited, true).unwrap();
    assert_eq!(rec.rounds_waited, u8::MAX);
}

#[test]
fn demand_register_lower_and_remove_keep_totals_in_step() {
    let mut r: LiquidationMarketRound = bytemuck::Zeroable::zeroed();
    let side = &mut r.sides[1];
    assert_eq!(side.register(7, 500).unwrap(), 0);
    assert_eq!(side.register(9, 300).unwrap(), 1);
    assert_eq!((side.open_events(), side.open_remaining_q()), (2, 800));
    side.lower(0, 7, 200).unwrap();
    assert_eq!(side.records[0].remaining_q(), 300);
    assert_eq!(side.open_remaining_q(), 600);
    // Another event's record, or a free one, is refused.
    assert!(side.lower(0, 9, 1).is_err());
    assert!(side.lower(5, 7, 1).is_err());
    // Lowering below the side total fails closed.
    assert!(side.lower(1, 9, 601).is_err());
    side.remove(0, 7, 300).unwrap();
    assert_eq!(side.records[0], DemandRecord::default());
    assert_eq!((side.open_events(), side.open_remaining_q()), (1, 300));
    // The freed record is taken by the next event.
    assert_eq!(side.register(11, 50).unwrap(), 0);
}

#[test]
fn demand_without_a_record_still_counts() {
    let mut r: LiquidationMarketRound = bytemuck::Zeroable::zeroed();
    let side = &mut r.sides[0];
    for i in 0..DEMAND_RECORDS_PER_SIDE {
        side.register(i as u64 + 1, 1).unwrap();
    }
    let slot = side.register(1_000, 40).unwrap();
    assert_eq!(slot, NO_DEMAND_SLOT);
    assert_eq!(side.open_events(), 129);
    assert_eq!(side.open_remaining_q(), 128 + 40);
    side.lower(NO_DEMAND_SLOT, 1_000, 15).unwrap();
    side.remove(NO_DEMAND_SLOT, 1_000, 25).unwrap();
    assert_eq!((side.open_events(), side.open_remaining_q()), (128, 128));
}

fn open_round(quota: u64, filled: u64, open: u64) -> LiquidationMarketRound {
    let mut r: LiquidationMarketRound = bytemuck::Zeroable::zeroed();
    r.set_round_started_ts(100);
    r.set_round_ends_ts(160);
    let s = &mut r.sides[1];
    s.set_quota_q(quota);
    s.set_filled_q(filled);
    s.set_open_remaining_q(open);
    r
}

#[test]
fn quota_follows_demand_inside_the_open_round() {
    // Quota 100, nothing filled, demand fell to 37: 30 can still be filled.
    let mut r = open_round(100, 0, 37);
    r.follow_demand(1, 10, 120).unwrap();
    assert_eq!(r.sides[1].quota_q(), 30);
    // Filled 40 and 25 left: the quota becomes 60 (what can still be met).
    let mut r = open_round(100, 40, 25);
    r.follow_demand(1, 10, 120).unwrap();
    assert_eq!(r.sides[1].quota_q(), 60);
    // The last event left: the quota is what was filled, so the round is served.
    let mut r = open_round(100, 40, 0);
    r.follow_demand(1, 10, 120).unwrap();
    assert_eq!(r.sides[1].quota_q(), 40);
    // Demand still above the quota: unchanged.
    let mut r = open_round(100, 0, 500);
    r.follow_demand(1, 10, 120).unwrap();
    assert_eq!(r.sides[1].quota_q(), 100);
    // A round that has ended, or none yet: its quota is kept.
    let mut r = open_round(100, 0, 0);
    r.follow_demand(1, 10, 160).unwrap();
    assert_eq!(r.sides[1].quota_q(), 100);
    let mut r: LiquidationMarketRound = bytemuck::Zeroable::zeroed();
    r.sides[1].set_quota_q(7);
    r.follow_demand(1, 10, 120).unwrap();
    assert_eq!(r.sides[1].quota_q(), 7);
    // A zero lot fails closed.
    assert!(open_round(100, 0, 0).follow_demand(1, 0, 120).is_err());
}

#[test]
fn last_event_leaving_resets_the_streak() {
    let mut r: LiquidationMarketRound = bytemuck::Zeroable::zeroed();
    let side = &mut r.sides[0];
    let a = side.register(1, 10).unwrap();
    let b = side.register(2, 5).unwrap();
    side.set_fail_streak(2);
    side.set_streak_start_seq(7);
    side.set_streak_start_ts(100);
    side.remove(a, 1, 10).unwrap();
    assert_eq!(side.fail_streak(), 2, "another event still waits: the streak is its own");
    side.remove(b, 2, 5).unwrap();
    assert_eq!(
        (side.fail_streak(), side.streak_start_seq(), side.streak_start_ts()),
        (0, 0, 0)
    );
}
