//! The strategy-fill record a leader fill writes. The instruction itself runs
//! in `tests/settlement/strategy_fill.rs`.
use super::*;
use crate::instructions::settlement::auth::order::{SIDE_BUY, SIDE_SELL};

const MARKET: Pubkey = Pubkey::new_from_array([7; 32]);

fn code<T>(r: Result<T>) -> u32 {
    match r {
        Ok(_) => panic!("must refuse"),
        Err(anchor_lang::error::Error::AnchorError(e)) => e.error_code_number,
        Err(other) => panic!("unexpected error: {other:?}"),
    }
}

/// A record as `init_if_needed` leaves it: zero after the discriminator.
fn empty_record() -> StrategyFill {
    let mut data = vec![0u8; StrategyFill::LEN];
    data[..8].copy_from_slice(<StrategyFill as anchor_lang::Discriminator>::DISCRIMINATOR);
    StrategyFill::try_deserialize(&mut data.as_slice()).unwrap()
}

fn order() -> LeaderOrder {
    LeaderOrder {
        root: Pubkey::new_from_array([1; 32]),
        leader: Pubkey::new_from_array([2; 32]),
        digest: [3; 32],
        market: MARKET,
        market_index: 0,
        side: SIDE_BUY,
        order_total: 10,
        bump: 250,
    }
}

/// A fill of `size` at `price` in `slot`, the leader resting (`maker`) or
/// taking liquidity; the leader's position and equity before it are
/// `position` and `equity`.
fn fill(maker: bool, size: u64, price: u64, slot: u64, position: i128, equity: i128) -> RecordFill {
    RecordFill {
        order: order(),
        size,
        price,
        maker,
        position_before: position,
        equity_before: equity,
        now: 1_000 + slot as i64,
        slot,
        prior: 0,
        admits: true,
        held: false,
    }
}

/// `u` as the next fill of `r`'s order: its signed prior filled size is
/// what `r` has recorded, so there is no unrecorded gap.
fn step(r: &StrategyFill, mut u: RecordFill) -> Result<StrategyFill> {
    u.prior = r.cumulative_filled;
    record_fill(r, &u)
}

#[test]
fn record_update_starts_a_run_on_the_first_resting_fill() {
    let r = step(&empty_record(), fill(true, 4, 100, 10, -3, 5_000)).unwrap();
    let o = order();
    assert_eq!(
        (
            r.version,
            r.vega_state,
            r.leader_trader_account,
            r.leader_order_digest,
            r.perp_market,
            r.market_index,
            r.side,
            r.order_total,
            r.bump,
        ),
        (
            STRATEGY_FILL_VERSION,
            o.root,
            o.leader,
            o.digest,
            o.market,
            o.market_index,
            o.side,
            o.order_total,
            o.bump,
        )
    );
    assert_eq!(
        (r.cumulative_filled, r.copied_through, r.run_quantity()),
        (4, 0, 4)
    );
    assert_eq!(
        (
            r.run_position_before,
            r.run_equity_before,
            r.run_notional,
            r.run_first_ts,
            r.run_first_slot,
        ),
        (-3, 5_000, 400, 1_010, 10)
    );
    assert_eq!(
        (
            r.fill_count,
            r.maker_filled,
            r.taker_filled,
            r.first_slot,
            r.last_slot,
            r.status,
        ),
        (1, 4, 0, 10, 10, StrategyFillStatus::Open)
    );
}

#[test]
fn later_resting_fills_only_add_notional() {
    let r = step(&empty_record(), fill(true, 4, 100, 10, -3, 5_000)).unwrap();
    // A later fill sees another position and equity: the run keeps its
    // first fill's snapshot and only grows.
    let r = step(&r, fill(true, 2, 110, 12, 1, 9_000)).unwrap();
    assert_eq!(
        (r.cumulative_filled, r.copied_through, r.run_quantity()),
        (6, 0, 6)
    );
    assert_eq!(
        (
            r.run_position_before,
            r.run_equity_before,
            r.run_notional,
            r.run_first_ts,
            r.run_first_slot,
        ),
        (-3, 5_000, 400 + 220, 1_010, 10)
    );
    assert_eq!(
        (r.fill_count, r.maker_filled, r.first_slot, r.last_slot),
        (2, 6, 10, 12)
    );
    // Once a slice has copied the run, the next resting fill starts a new one.
    let mut copied = r.clone();
    copied.copied_through = copied.cumulative_filled;
    let r = step(&copied, fill(true, 1, 120, 20, 5, 7_000)).unwrap();
    assert_eq!(
        (
            r.run_quantity(),
            r.run_position_before,
            r.run_equity_before,
            r.run_notional,
            r.run_first_slot,
        ),
        (1, 5, 7_000, 120, 20)
    );
}

#[test]
fn taker_fill_starts_a_run_like_a_resting_fill() {
    assert!(policy::taker_fill_is_copyable(policy::MARKETABLE_LEADER));
    assert!(copyable(false));
    assert!(copyable(true));
    // The first maker pair of a matching event where the leader took
    // liquidity starts the run from the leader's position and equity before
    // it.
    let r = step(&empty_record(), fill(false, 3, 100, 10, 0, 5_000)).unwrap();
    assert_eq!(
        (
            r.cumulative_filled,
            r.copied_through,
            r.run_quantity(),
            r.copyable_run_quantity(),
            r.taker_filled,
            r.maker_filled,
            r.fill_count,
        ),
        (3, 0, 3, 3, 3, 0, 1)
    );
    assert_eq!(
        (
            r.run_position_before,
            r.run_equity_before,
            r.run_notional,
            r.run_first_slot,
            r.run_first_ts,
        ),
        (0, 5_000, 300, 10, 1_010)
    );
    // The event's next pair adds to the same run: one run, so one slice, for
    // the whole event; the "before" fields stay those of the first pair.
    let r = step(&r, fill(false, 1, 101, 10, 3, 4_990)).unwrap();
    assert_eq!(
        (
            r.run_quantity(),
            r.run_position_before,
            r.run_equity_before,
            r.run_notional,
            r.taker_filled,
            r.fill_count,
        ),
        (4, 0, 5_000, 401, 4, 2)
    );
    // The remainder then rests: its resting fill also joins the uncopied run.
    let r = step(&r, fill(true, 2, 105, 11, 4, 6_000)).unwrap();
    assert_eq!(
        (r.cumulative_filled, r.copied_through, r.run_quantity()),
        (6, 0, 6)
    );
    assert_eq!(
        (r.run_notional, r.maker_filled, r.taker_filled),
        (611, 2, 4)
    );
    // Once a slice has copied the run, the next taker fill starts a new one.
    let mut copied = r.clone();
    copied.copied_through = copied.cumulative_filled;
    let r = step(&copied, fill(false, 1, 120, 20, 6, 7_000)).unwrap();
    assert_eq!(
        (
            r.copied_through,
            r.run_quantity(),
            r.run_position_before,
            r.run_equity_before,
            r.run_notional,
            r.run_first_slot,
        ),
        (6, 1, 6, 7_000, 120, 20)
    );
}

#[test]
fn taker_fill_after_a_run_started_joins_it() {
    let r = step(&empty_record(), fill(true, 4, 100, 10, 0, 5_000)).unwrap();
    // A copy rule never refuses the leader's own settlement: the taker fill
    // joins the open run and keeps the run's "before" fields.
    let n = step(&r, fill(false, 1, 102, 11, 4, 4_000)).unwrap();
    assert_eq!(
        (
            n.cumulative_filled,
            n.copied_through,
            n.run_quantity(),
            n.run_position_before,
            n.run_equity_before,
            n.run_notional,
            n.maker_filled,
            n.taker_filled,
        ),
        (5, 0, 5, 0, 5_000, 502, 4, 1)
    );
    check_record(&r, &order(), r.cumulative_filled, 1, copyable(false)).unwrap();
    // The refusal is kept for a policy that does not copy taker fills.
    assert_eq!(
        code(check_record(&r, &order(), r.cumulative_filled, 1, false)),
        u32::from(CopyError::LeaderRunOrder)
    );
}

#[test]
fn status_filled_at_order_size() {
    let r = step(&empty_record(), fill(true, 6, 100, 10, 0, 5_000)).unwrap();
    assert_eq!(r.status, StrategyFillStatus::Open);
    let r = step(&r, fill(true, 4, 100, 11, 6, 5_000)).unwrap();
    assert_eq!(
        (r.cumulative_filled, r.status),
        (10, StrategyFillStatus::Filled)
    );
    // A filled record takes no further fill.
    assert_eq!(
        code(step(&r, fill(true, 1, 100, 12, 10, 5_000))),
        u32::from(CopyError::RecordBinding)
    );
    // A taker fill that fills the order is recorded `Filled` too, and its
    // run still waits for a slice.
    let r = step(&empty_record(), fill(false, 10, 100, 10, 0, 5_000)).unwrap();
    assert_eq!(
        (
            r.cumulative_filled,
            r.copied_through,
            r.run_quantity(),
            r.status
        ),
        (10, 0, 10, StrategyFillStatus::Filled)
    );
}

#[test]
fn a_record_of_another_order_or_an_overfill_is_refused_and_unchanged() {
    let base = step(&empty_record(), fill(true, 4, 100, 10, 0, 5_000)).unwrap();
    let edits: [fn(&mut LeaderOrder); 8] = [
        |o| o.root = Pubkey::new_from_array([9; 32]),
        |o| o.leader = Pubkey::new_from_array([9; 32]),
        |o| o.digest = [9; 32],
        |o| o.market = Pubkey::new_from_array([9; 32]),
        |o| o.market_index = 1,
        |o| o.side = SIDE_SELL,
        |o| o.order_total = 11,
        |o| o.bump = 249,
    ];
    for (i, edit) in edits.iter().enumerate() {
        let mut u = fill(true, 1, 100, 11, 4, 5_000);
        edit(&mut u.order);
        assert_eq!(
            code(step(&base, u)),
            u32::from(CopyError::RecordBinding),
            "binding {i}"
        );
    }
    // Past the order size.
    assert_eq!(
        code(step(&base, fill(true, 7, 100, 11, 4, 5_000))),
        u32::from(CopyError::RecordBinding)
    );
    // Another record version, and a record ended another way.
    for edit in [
        (|r: &mut StrategyFill| r.version = 1) as fn(&mut StrategyFill),
        |r| r.status = StrategyFillStatus::Cancelled,
        |r| r.status = StrategyFillStatus::Expired,
    ] {
        let mut r = base.clone();
        edit(&mut r);
        assert_eq!(
            code(step(&r, fill(true, 1, 100, 11, 4, 5_000))),
            u32::from(CopyError::RecordBinding)
        );
    }
}

#[test]
fn a_zero_fill_or_an_overflowing_notional_is_refused() {
    assert_eq!(
        code(step(&empty_record(), fill(true, 0, 100, 10, 0, 5_000))),
        u32::from(CopyError::RecordBinding)
    );
    let mut u = fill(true, 4, 100, 10, 0, 5_000);
    let mut r = record_fill(&empty_record(), &u).unwrap();
    r.run_notional = u128::MAX - 399;
    u.price = 101;
    assert_eq!(code(step(&r, u)), u32::from(VegaError::MathOverflow));
}

#[test]
fn strategy_sides_need_at_least_one_side() {
    let none = StrategySides {
        maker: None,
        taker: None,
    };
    assert_eq!(code(none.require_any()), u32::from(CopyError::StrategySide));
    for s in [
        StrategySides {
            maker: Some([1; 32]),
            taker: None,
        },
        StrategySides {
            maker: None,
            taker: Some([1; 32]),
        },
        StrategySides {
            maker: Some([1; 32]),
            taker: Some([2; 32]),
        },
    ] {
        s.require_any().unwrap();
    }
}

/// A fill made while the strategy admits no entries but is not held (the
/// leader paused or is winding down).
fn not_admitting(mut u: RecordFill) -> RecordFill {
    u.admits = false;
    u
}

#[test]
fn a_run_with_fills_before_and_during_a_pause_blocks_exactly_the_paused_fills() {
    let r = step(&empty_record(), fill(true, 2, 100, 10, 0, 5_000)).unwrap();
    assert_eq!((r.run_blocked_quantity, r.copyable_run_quantity()), (0, 2));
    let r = step(&r, not_admitting(fill(true, 3, 100, 11, 2, 5_000))).unwrap();
    assert_eq!(
        (
            r.run_quantity(),
            r.run_blocked_quantity,
            r.copyable_run_quantity()
        ),
        (5, 3, 2)
    );
    // Resumed: a later fill is copyable, the paused part stays blocked.
    let r = step(&r, fill(true, 1, 100, 12, 5, 5_000)).unwrap();
    assert_eq!(
        (
            r.run_quantity(),
            r.run_blocked_quantity,
            r.copyable_run_quantity()
        ),
        (6, 3, 3)
    );
    // Recording is never refused for it: the run fields are those of the
    // first fill, and the notional counts every fill.
    assert_eq!((r.run_notional, r.run_first_slot), (600, 10));
    // A new run starts unblocked, and a run starting during a pause is
    // blocked from its first fill.
    let mut copied = r.clone();
    copied.copied_through = copied.cumulative_filled;
    let n = step(&copied, fill(true, 1, 100, 20, 6, 5_000)).unwrap();
    assert_eq!((n.run_blocked_quantity, n.copyable_run_quantity()), (0, 1));
    let n = step(&copied, not_admitting(fill(true, 2, 100, 20, 6, 5_000))).unwrap();
    assert_eq!((n.run_blocked_quantity, n.copyable_run_quantity()), (2, 0));
}

/// A fill made while the config authority holds the strategy.
fn authority_held(mut u: RecordFill) -> RecordFill {
    u.admits = false;
    u.held = true;
    u
}

#[test]
fn a_paused_fill_blocks_entries_but_is_not_held() {
    let r = step(
        &empty_record(),
        not_admitting(fill(true, 3, 100, 10, 0, 5_000)),
    )
    .unwrap();
    assert_eq!(
        (
            r.run_quantity(),
            r.run_blocked_quantity,
            r.run_exit_held_quantity
        ),
        (3, 3, 0)
    );
}

#[test]
fn fills_made_during_an_authority_hold_are_counted_as_held() {
    // Zero: an unheld run has no held part.
    let r = step(&empty_record(), fill(true, 2, 100, 10, 0, 5_000)).unwrap();
    assert_eq!((r.run_blocked_quantity, r.run_exit_held_quantity), (0, 0));
    // Partial: a held fill inside the run is blocked and held.
    let r = step(&r, authority_held(fill(true, 3, 100, 11, 2, 5_000))).unwrap();
    assert_eq!(
        (
            r.run_quantity(),
            r.run_blocked_quantity,
            r.run_exit_held_quantity
        ),
        (5, 3, 3)
    );
    // A paused fill after it is blocked but not held; a released fill is
    // neither.
    let r = step(&r, not_admitting(fill(true, 1, 100, 12, 5, 5_000))).unwrap();
    let r = step(&r, fill(true, 1, 100, 13, 6, 5_000)).unwrap();
    assert_eq!(
        (
            r.run_quantity(),
            r.run_blocked_quantity,
            r.run_exit_held_quantity,
            r.copyable_run_quantity()
        ),
        (7, 4, 3, 3)
    );
    // A held flag counts even if the admits bit says otherwise: a hold
    // never admits entries.
    let mut u = fill(true, 1, 100, 14, 7, 5_000);
    u.held = true;
    let r = step(&r, u).unwrap();
    assert_eq!((r.run_blocked_quantity, r.run_exit_held_quantity), (5, 4));
    // Whole run held, from its first fill; a new run resets the count.
    let mut copied = r.clone();
    copied.copied_through = copied.cumulative_filled;
    let n = step(&copied, authority_held(fill(true, 2, 100, 20, 8, 5_000))).unwrap();
    assert_eq!(
        (
            n.run_quantity(),
            n.run_blocked_quantity,
            n.run_exit_held_quantity
        ),
        (2, 2, 2)
    );
    let n = step(&copied, fill(true, 2, 100, 20, 8, 5_000)).unwrap();
    assert_eq!((n.run_blocked_quantity, n.run_exit_held_quantity), (0, 0));
}

/// A buy order of 10 against the leader's short of 4: the run's first 4
/// atoms reduce, the rest open a long. Only held atoms inside the first 4
/// count against exits; all held atoms are blocked from entries.
#[test]
fn only_held_atoms_of_the_reducing_part_count_against_exits() {
    let r = step(&empty_record(), fill(true, 3, 100, 10, -4, 5_000)).unwrap();
    assert_eq!(r.run_exit_held_quantity, 0);
    // Atoms 3..6 held: 1 of them reduces.
    let r = step(&r, authority_held(fill(true, 3, 100, 11, -1, 5_000))).unwrap();
    assert_eq!(
        (
            r.run_quantity(),
            r.run_blocked_quantity,
            r.run_exit_held_quantity
        ),
        (6, 3, 1)
    );
    // Atoms 6..8 held: all past the reduction.
    let r = step(&r, authority_held(fill(true, 2, 100, 12, 2, 5_000))).unwrap();
    assert_eq!(
        (
            r.run_quantity(),
            r.run_blocked_quantity,
            r.run_exit_held_quantity
        ),
        (8, 5, 1)
    );
    // A run held from its first fill counts exactly the reduction.
    let r = step(
        &empty_record(),
        authority_held(fill(true, 6, 100, 10, -4, 5_000)),
    )
    .unwrap();
    assert_eq!((r.run_blocked_quantity, r.run_exit_held_quantity), (6, 4));
}

#[test]
fn held_exit_part_overlaps_the_reducing_part() {
    let mut r = empty_record();
    r.side = SIDE_BUY;
    r.run_position_before = -4;
    assert_eq!(
        (
            held_exit_part(&r, 0, 3),
            held_exit_part(&r, 3, 3),
            held_exit_part(&r, 4, 3),
            held_exit_part(&r, 0, 4),
            held_exit_part(&r, 0, 0)
        ),
        (3, 1, 0, 4, 0)
    );
    // A sell reduces a long; a run that only adds counts whole.
    r.side = SIDE_SELL;
    r.run_position_before = 4;
    assert_eq!(held_exit_part(&r, 2, 5), 2);
    r.run_position_before = -4;
    assert_eq!(held_exit_part(&r, 2, 5), 5);
    r.run_position_before = 0;
    assert_eq!(held_exit_part(&r, 0, 5), 5);
    // At the edge of u64 the overlap never overflows.
    r.run_position_before = i128::from(u64::MAX);
    assert_eq!(held_exit_part(&r, u64::MAX - 1, u64::MAX), 1);
}

/// An unrecorded gap inside an open run, booked by a fill made during a
/// hold, counts as held (its eligibility cannot be shown); booked by a live
/// fill it does not. Run: buy order against a short of 4.
#[test]
fn a_gap_booked_during_a_hold_counts_as_held() {
    let r = step(&empty_record(), fill(true, 1, 100, 10, -4, 5_000)).unwrap();
    // Gap of 2 (atoms 1..3), booked by a held fill of 2 (atoms 3..5): the
    // gap and 1 atom of the fill reduce.
    let mut u = authority_held(fill(true, 2, 100, 11, -1, 5_000));
    u.prior = 3;
    let h = record_fill(&r, &u).unwrap();
    assert_eq!(
        (
            h.unrecorded_quantity,
            h.run_quantity(),
            h.run_blocked_quantity,
            h.run_exit_held_quantity
        ),
        (2, 5, 4, 3)
    );
    // The same gap booked by a live fill: blocked, not held.
    let mut u = fill(true, 2, 100, 11, -1, 5_000);
    u.prior = 3;
    let l = record_fill(&r, &u).unwrap();
    assert_eq!((l.run_blocked_quantity, l.run_exit_held_quantity), (2, 0));
}

#[test]
fn a_held_taker_fill_is_blocked_and_exit_held() {
    // Run only adds (flat leader): every held atom is held from exits too.
    let r = step(
        &empty_record(),
        authority_held(fill(false, 3, 100, 10, 0, 5_000)),
    )
    .unwrap();
    assert_eq!(
        (
            r.copied_through,
            r.run_quantity(),
            r.run_blocked_quantity,
            r.run_exit_held_quantity,
            r.copyable_run_quantity(),
        ),
        (0, 3, 3, 3, 0)
    );
    // A held taker buy reducing a short of 2: the first 2 atoms are its exit
    // part, held; the rest only adds and is blocked.
    let r = step(
        &empty_record(),
        authority_held(fill(false, 3, 100, 10, -2, 5_000)),
    )
    .unwrap();
    assert_eq!(
        (
            r.run_quantity(),
            r.run_blocked_quantity,
            r.run_exit_held_quantity
        ),
        (3, 3, 2)
    );
}

#[test]
fn the_first_record_starts_at_the_orders_prior_filled_size() {
    let mut u = fill(true, 2, 100, 10, 7, 5_000);
    u.prior = 3;
    let r = record_fill(&empty_record(), &u).unwrap();
    assert_eq!(
        (
            r.first_prior_filled,
            r.cumulative_filled,
            r.copied_through,
            r.run_quantity(),
            r.maker_filled,
            r.unrecorded_quantity,
        ),
        (3, 5, 3, 2, 2, 0)
    );
    // The part before the record never counts against the order size twice.
    let mut over = fill(true, 8, 100, 10, 7, 5_000);
    over.prior = 3;
    assert_eq!(
        code(record_fill(&empty_record(), &over)),
        u32::from(CopyError::RecordBinding)
    );
}

#[test]
fn an_unrecorded_gap_is_booked_and_never_copied() {
    // Run open: 2 recorded, then 3 settled elsewhere, then a resting fill of 1.
    let r = step(&empty_record(), fill(true, 2, 100, 10, 0, 5_000)).unwrap();
    let mut u = fill(true, 1, 100, 12, 5, 5_000);
    u.prior = 5;
    let r = record_fill(&r, &u).unwrap();
    assert_eq!(
        (
            r.cumulative_filled,
            r.unrecorded_quantity,
            r.copied_through,
            r.run_quantity(),
            r.run_blocked_quantity,
            r.copyable_run_quantity(),
            r.maker_filled,
            r.fill_count,
        ),
        (6, 3, 0, 6, 3, 3, 3, 2)
    );
    // The gap is not notional of the run.
    assert_eq!(r.run_notional, 300);

    // Run empty: the gap is excluded with `copied_through`, and the fill
    // starts a new run after it.
    let mut r = step(&empty_record(), fill(false, 2, 100, 10, 0, 5_000)).unwrap();
    r.copied_through = r.cumulative_filled;
    let mut u = fill(true, 1, 100, 12, 4, 6_000);
    u.prior = 4;
    let r = record_fill(&r, &u).unwrap();
    assert_eq!(
        (
            r.cumulative_filled,
            r.unrecorded_quantity,
            r.copied_through,
            r.run_quantity(),
            r.run_blocked_quantity,
            r.run_position_before,
            r.run_equity_before,
        ),
        (5, 2, 4, 1, 0, 4, 6_000)
    );

    // A taker fill after a gap with no run open starts the run after the
    // gap, which stays excluded.
    let mut r = step(&empty_record(), fill(false, 2, 100, 10, 0, 5_000)).unwrap();
    r.copied_through = r.cumulative_filled;
    let mut u = fill(false, 1, 100, 12, 4, 6_000);
    u.prior = 4;
    let r = record_fill(&r, &u).unwrap();
    assert_eq!(
        (
            r.cumulative_filled,
            r.unrecorded_quantity,
            r.copied_through,
            r.run_quantity(),
            r.run_blocked_quantity,
            r.run_position_before,
            r.run_equity_before,
        ),
        (5, 2, 4, 1, 0, 4, 6_000)
    );

    // A taker fill opening the run, then a gap inside it: the gap is
    // blocked, never copied.
    let r = step(&empty_record(), fill(false, 2, 100, 10, 0, 5_000)).unwrap();
    let mut u = fill(true, 1, 100, 12, 4, 6_000);
    u.prior = 4;
    let r = record_fill(&r, &u).unwrap();
    assert_eq!(
        (
            r.cumulative_filled,
            r.unrecorded_quantity,
            r.copied_through,
            r.run_quantity(),
            r.run_blocked_quantity,
            r.copyable_run_quantity(),
            r.run_position_before,
            r.run_equity_before,
        ),
        (5, 2, 0, 5, 2, 3, 0, 5_000)
    );
}

#[test]
fn continuity_and_a_prior_behind_the_record() {
    let r = step(&empty_record(), fill(true, 2, 100, 10, 0, 5_000)).unwrap();
    // The prior equal to what is recorded: no gap.
    let n = step(&r, fill(true, 1, 100, 11, 2, 5_000)).unwrap();
    assert_eq!((n.cumulative_filled, n.unrecorded_quantity), (3, 0));
    // A prior below what is recorded cannot come from the order: refused.
    let mut u = fill(true, 1, 100, 11, 2, 5_000);
    u.prior = 1;
    assert_eq!(
        code(record_fill(&r, &u)),
        u32::from(CopyError::RecordBinding)
    );
    // A gap that would take the order past its size is refused too.
    let mut u = fill(true, 1, 100, 11, 2, 5_000);
    u.prior = 10;
    assert_eq!(
        code(record_fill(&r, &u)),
        u32::from(CopyError::RecordBinding)
    );
    // A taker fill after a gap inside an open run joins the run; the gap
    // is blocked.
    let mut u = fill(false, 1, 100, 11, 2, 5_000);
    u.prior = 4;
    let n = record_fill(&r, &u).unwrap();
    assert_eq!(
        (
            n.cumulative_filled,
            n.unrecorded_quantity,
            n.run_quantity(),
            n.run_blocked_quantity,
            n.copyable_run_quantity(),
            n.taker_filled,
        ),
        (5, 2, 5, 2, 3, 1)
    );
}

/// A fill that starts the record's run numbers it; a fill joining the open
/// run keeps the run's ordinal, and a fill that leaves the run empty starts
/// nothing. A record's next run after a slice opened the last one starts
/// again. The ordinals themselves come from the strategy's run table
/// (`state/copy/tests.rs`).
#[test]
fn a_run_starts_on_the_fill_that_opens_it() {
    let empty = empty_record();
    let first = step(&empty, fill(true, 4, 100, 10, 0, 5_000)).unwrap();
    assert!(starts_run(&empty, &first));
    let mut stamped = first.clone();
    stamped.run_ordinal = 7;
    let joined = step(&stamped, fill(true, 2, 100, 11, 4, 5_000)).unwrap();
    assert!(!starts_run(&stamped, &joined));
    assert_eq!(joined.run_ordinal, 7, "a joining fill keeps the ordinal");
    // A slice opened the run: the next fill starts a new one.
    let mut opened = joined.clone();
    opened.copied_through = opened.cumulative_filled;
    opened.run_ordinal = 0;
    let again = step(&opened, fill(true, 1, 100, 12, 6, 5_000)).unwrap();
    assert!(starts_run(&opened, &again));
    // No run before and none after (the order's progress only).
    assert!(!starts_run(&opened, &opened));
    // A gap while no run is open moves `copied_through` with it: no run.
    let mut gap = opened.clone();
    gap.cumulative_filled += 3;
    gap.copied_through += 3;
    assert!(!starts_run(&opened, &gap));
}

fn leg(record: StrategyFill) -> RecordedLeg {
    RecordedLeg {
        record: Box::new(record),
        size: 1,
        price: 100,
        unrecorded_gap: 0,
    }
}

/// `number_run`: a fill that starts the record's run takes the market's next
/// ordinal; a fill joining the open run is allowed only while that run is
/// the market's latest started run (`RunSuperseded` once another order's run
/// started after it, a gap-only join included); a fill starting nothing
/// leaves the table alone.
#[test]
fn a_fill_joins_its_run_only_while_it_is_the_latest() {
    let mut data = vec![0u8; Strategy::LEN];
    data[..8].copy_from_slice(<Strategy as anchor_lang::Discriminator>::DISCRIMINATOR);
    let mut strategy = Strategy::try_deserialize(&mut data.as_slice()).unwrap();
    let empty = empty_record();
    // Order A starts run 1.
    let first = step(&empty, fill(true, 4, 100, 10, 0, 5_000)).unwrap();
    let mut steps = vec![leg(first.clone())];
    let runs = number_run(&strategy, 0, &empty, &mut steps)
        .unwrap()
        .expect("starts a run");
    assert_eq!(steps[0].record.run_ordinal, 1);
    strategy.runs = *runs;
    let a = (*steps[0].record).clone();
    // A joins its own run while it is the latest.
    let joined = step(&a, fill(true, 2, 100, 11, 4, 5_000)).unwrap();
    let mut steps = vec![leg(joined.clone())];
    assert!(number_run(&strategy, 0, &a, &mut steps).unwrap().is_none());
    assert_eq!(steps[0].record.run_ordinal, 1);
    // Order B's run starts in the same market: A's run is superseded.
    strategy.runs.start_run(0).unwrap();
    let mut steps = vec![leg(joined.clone())];
    assert_eq!(
        code(number_run(&strategy, 0, &a, &mut steps)),
        u32::from(CopyError::RunSuperseded)
    );
    // A gap joining A's run is refused the same way.
    let mut gapped = a.clone();
    gapped.cumulative_filled += 1;
    gapped.run_blocked_quantity += 1;
    let mut steps = vec![leg(gapped)];
    assert_eq!(
        code(number_run(&strategy, 0, &a, &mut steps)),
        u32::from(CopyError::RunSuperseded)
    );
    // Another market's run does not supersede A's run in market 0.
    let mut other = strategy.clone();
    other.runs = RunTable::default();
    let start = other.runs.start_run(0).unwrap();
    other.runs.start_run(3).unwrap();
    let mut a_other = a.clone();
    a_other.run_ordinal = start;
    let mut steps = vec![leg(joined)];
    assert!(number_run(&other, 0, &a_other, &mut steps).unwrap().is_none());
    // No run before or after: nothing numbered, nothing checked.
    let mut steps = vec![leg(empty.clone())];
    assert!(number_run(&strategy, 0, &empty, &mut steps).unwrap().is_none());
    let mut none: Vec<RecordedLeg> = Vec::new();
    assert!(number_run(&strategy, 0, &empty, &mut none).unwrap().is_none());
}
