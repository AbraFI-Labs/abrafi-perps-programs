use super::*;
use crate::state::{PendingGainSlot, FUNDING_SETTLEMENT_VERSION, MAX_PENDING_GAIN_SLOTS};

const S: i128 = crate::clearing::BASE_SCALE;
/// One USDaf in atoms, and in cash units.
const USDAF: u64 = 1_000_000;
const CASH: u128 = USDAF as u128 * BASE_SCALE as u128;

#[cfg(feature = "borrow-auction")]
fn usd(n: i128) -> i128 {
    n * CASH as i128
}

#[cfg(feature = "borrow-auction")]
fn cash_usd(n: i128) -> FundingCashState {
    FundingCashState {
        cash_numerator: usd(n),
        remainder: 0,
    }
}

fn code(e: Error) -> u32 {
    match e {
        Error::AnchorError(a) => a.error_code_number,
        Error::ProgramError(p) => panic!("unexpected program error {p:?}"),
    }
}

fn ledger(total: u128) -> FundingSettlementLedger {
    FundingSettlementLedger {
        version: FUNDING_SETTLEMENT_VERSION,
        units: 1,
        epoch: 7,
        pool: Pubkey::default(),
        pending_gain_total: total,
        pending_loss_total: 0,
        next_ticket: 3,
        head_ticket: 1,
        bump: 255,
        open_residual: 0,
        closed_residual: 0,
        closed_residual_shares: 0,
    }
}

/// A trader holding queued gains of 3 (ticket 1) and 5 (ticket 2).
fn settlement() -> FundingSettlement {
    let mut slots = [PendingGainSlot::default(); MAX_PENDING_GAIN_SLOTS];
    slots[0] = PendingGainSlot {
        ticket: 1,
        amount: (3 * S) as u128,
        fee: 0,
    };
    slots[1] = PendingGainSlot {
        ticket: 2,
        amount: (5 * S) as u128,
        fee: 0,
    };
    FundingSettlement {
        version: FUNDING_SETTLEMENT_VERSION,
        units: 1,
        epoch: 7,
        pool: Pubkey::default(),
        trader_account: Pubkey::new_unique(),
        recorded_loss: 0,
        slot_count: 2,
        slots,
        overflow: 0,
        overflow_fee: 0,
        bump: 255,
    }
}

fn cash(units: i128) -> FundingCashState {
    FundingCashState {
        cash_numerator: units * S,
        remainder: 0,
    }
}

#[test]
fn with_the_switch_off_the_cover_nets_nothing() {
    let (mut s, mut l, mut c, mut agg) = (settlement(), ledger((8 * S) as u128), cash(-6), 100 * S);
    let (s0, l0) = (s.clone(), l.clone());
    let netted = net_own_gain(false, &mut s, &mut l, &mut c, &mut agg, (6 * S) as u128).unwrap();
    assert_eq!(netted, 0);
    assert_eq!((s, l, c, agg), (s0, l0, cash(-6), 100 * S));
}

#[test]
fn with_the_switch_on_the_cover_nets_the_own_gain_newest_first() {
    let (mut s, mut l, mut c, mut agg) = (settlement(), ledger((8 * S) as u128), cash(-6), 100 * S);
    let netted = net_own_gain(true, &mut s, &mut l, &mut c, &mut agg, (6 * S) as u128).unwrap();
    // Ticket 2 (5) first, then 1 of ticket 1; both stay queued.
    assert_eq!(netted, (6 * S) as u128);
    assert_eq!(
        (s.slots[0].amount, s.slots[1].amount, s.slot_count),
        ((2 * S) as u128, 0, 2)
    );
    assert_eq!(
        (l.pending_gain_total, c, agg),
        ((2 * S) as u128, cash(0), 106 * S)
    );
}

#[test]
fn with_the_switch_on_the_cover_nets_at_most_the_own_gain() {
    let (mut s, mut l, mut c, mut agg) =
        (settlement(), ledger((8 * S) as u128), cash(-10), 100 * S);
    let netted = net_own_gain(true, &mut s, &mut l, &mut c, &mut agg, (10 * S) as u128).unwrap();
    assert_eq!(netted, (8 * S) as u128);
    assert_eq!(
        (s.pending_gain().unwrap(), l.pending_gain_total, c, agg),
        (0, 0, cash(-2), 108 * S)
    );
}

#[test]
fn a_loss_needs_whole_atoms_rounded_up() {
    let scale = BASE_SCALE as u128;
    assert_eq!(atoms_needed(0).unwrap(), 0);
    assert_eq!(atoms_needed(1).unwrap(), 1);
    assert_eq!(atoms_needed(scale).unwrap(), 1);
    assert_eq!(atoms_needed(scale + 1).unwrap(), 2);
    assert_eq!(atoms_needed(200 * CASH).unwrap(), 200 * USDAF);
    assert_eq!(
        code(atoms_needed(u128::MAX).unwrap_err()),
        u32::from(VegaError::MathOverflow)
    );
}

#[test]
#[cfg(feature = "borrow-auction")]
fn the_reassessment_threshold_runs_from_maintenance_to_initial() {
    assert_eq!(reassess_threshold(100, 300, 0).unwrap(), 100);
    assert_eq!(reassess_threshold(100, 300, 10_000).unwrap(), 300);
    assert_eq!(reassess_threshold(100, 300, 5_000).unwrap(), 200);
    // Rounded up against the trader.
    assert_eq!(reassess_threshold(0, 1, 1).unwrap(), 1);
    assert_eq!(reassess_threshold(0, 3, 5_000).unwrap(), 2);
    // A flat account needs nothing.
    assert_eq!(reassess_threshold(0, 0, 10_000).unwrap(), 0);
    // Initial below maintenance cannot lower the bar.
    assert_eq!(reassess_threshold(300, 100, 10_000).unwrap(), 300);
}

/// The default test leaves out the part of the loss the
/// reassessment cannot cover: negative cash after the draw counts as 0;
/// zero or positive cash counts as it is.
#[test]
#[cfg(feature = "borrow-auction")]
fn the_reassessment_test_leaves_the_uncovered_part_out() {
    let zero = FundingCashState {
        cash_numerator: 0,
        remainder: 0,
    };
    assert_eq!(reassess_test_cash(cash(-400)).unwrap(), zero);
    let carry_only = FundingCashState {
        cash_numerator: 0,
        remainder: -1,
    };
    assert_eq!(reassess_test_cash(carry_only).unwrap(), zero);
    assert_eq!(reassess_test_cash(cash(0)).unwrap(), cash(0));
    let above = FundingCashState {
        cash_numerator: 5,
        remainder: 3,
    };
    assert_eq!(reassess_test_cash(above).unwrap(), above);
}

#[test]
#[cfg(feature = "borrow-auction")]
fn reassessment_room_is_bounded_by_authorization_cap_and_pool_cash() {
    use crate::events::CoverDeferReason::LineCap;
    use crate::instructions::debt::cover_outcome::CoverLimit::{PoolShort, Skipped};
    let r = |delta, sale, rest| Room { delta, sale, rest };
    // need, A, used (C + R + Q), C + R, cap, free cash.
    assert_eq!(
        reassessment_room(600, 2_000, 300, 300, 0, 10_000),
        r(600, 0, None)
    );
    assert_eq!(
        reassessment_room(600, 1_000, 300, 300, 0, 10_000),
        r(600, 0, None)
    );
    // The authorization short: the sale is only what it cannot cover.
    assert_eq!(
        reassessment_room(600, 500, 300, 300, 0, 10_000),
        r(200, 400, None)
    );
    assert_eq!(
        reassessment_room(600, 2_000, 300, 300, 0, 100),
        r(100, 0, Some(PoolShort))
    );
    // Both short: 400 for sale, the 100 only the pool stopped waits on it.
    assert_eq!(
        reassessment_room(600, 500, 300, 300, 0, 100),
        r(100, 400, Some(PoolShort))
    );
    // Authorization used up, released-never-drawn capacity included.
    assert_eq!(
        reassessment_room(600, 500, 500, 300, 0, 10_000),
        r(0, 600, None)
    );
    assert_eq!(
        reassessment_room(600, 500, 900, 300, 0, 10_000),
        r(0, 600, None)
    );
    // The per-record cap on C + R is a protocol limit: deferred, not sold.
    assert_eq!(
        reassessment_room(600, 2_000, 300, 300, 400, 10_000),
        r(100, 0, Some(Skipped(LineCap)))
    );
    assert_eq!(
        reassessment_room(600, 2_000, 300, 300, 900, 10_000),
        r(600, 0, None)
    );
    // Cap and pool both short: the tighter one is named.
    assert_eq!(
        reassessment_room(600, 2_000, 300, 300, 400, 50),
        r(50, 0, Some(PoolShort))
    );
    // Exactly enough of each.
    assert_eq!(
        reassessment_room(600, 900, 300, 300, 900, 600),
        r(600, 0, None)
    );
}

/// The reassessment example of the design (recognition on): A = 2,000,
/// C = 0, R = 300, cash 0, H = 3,000, flat (MM = IM = 0), a 900 loss.
/// The draw takes R (P = 300, C = 300, R = 0) and 600 remain. With
/// A = 2,000 or 1,000, Δ = 600 and equity after is 0 + min(3,000, 900) −
/// 900 = 0 >= 0: all drawn. With A = 500, Δ = 200: under the default test
/// (remainder left out) equity is 0 + min(3,000, 500) − 500 = 0 and the
/// 200 is drawn, 400 left; with the remainder counted it would be −400.
#[test]
#[cfg(feature = "borrow-auction")]
fn reassessment_examples_a_2000_1000_500() {
    use crate::instructions::collateral::collateral_value::cross_equity;
    use crate::math::collateral::CollateralValue;
    use crate::state::config::COLLATERAL_RECOGNITION_LINE_CAPPED as ON;
    let values = [CollateralValue {
        value: 3_000 * CASH,
        share_bps: 10_000,
    }];
    let threshold = reassess_threshold(0, 0, 0).unwrap();
    // After the draw from R: cash −600 USDaf, P = 300, C = 300, R = 0.
    let after_d1 = cash_usd(-600);
    let need = atoms_needed(600 * CASH).unwrap();
    let equity_after = |delta: u64, counted: bool| {
        let lent = i128::try_from(atoms_to_cash(delta).unwrap()).unwrap();
        let c = FundingCashState {
            cash_numerator: after_d1.cash_numerator + lent,
            remainder: 0,
        };
        let c = if counted {
            c
        } else {
            reassess_test_cash(c).unwrap()
        };
        let p = 300 * USDAF + delta;
        let line = LineMargin {
            debt: atoms_to_cash(p).unwrap(),
            principal: p,
            reserved: 0,
            recognition: ON,
        };
        cross_equity(c, &values, &line).unwrap().cash_numerator
    };
    for a in [2_000, 1_000] {
        let room = reassessment_room(need, a * USDAF, 300 * USDAF, 300 * USDAF, 0, 10_000 * USDAF);
        let delta = room.delta;
        assert_eq!(
            (delta, room.sale, room.rest),
            (600 * USDAF, 0, None),
            "A = {a}"
        );
        assert_eq!(equity_after(delta, false), 0);
        assert!(equity_after(delta, false) >= threshold);
    }
    let room = reassessment_room(
        need,
        500 * USDAF,
        300 * USDAF,
        300 * USDAF,
        0,
        10_000 * USDAF,
    );
    let delta = room.delta;
    assert_eq!(
        (delta, room.sale, room.rest),
        (200 * USDAF, 400 * USDAF, None)
    );
    assert_eq!(equity_after(delta, false), 0, "default: remainder left out");
    assert!(equity_after(delta, false) >= threshold);
    assert_eq!(equity_after(delta, true), usd(-400), "remainder counted");
    assert!(equity_after(delta, true) < threshold);
}

/// When Δ is not reserved (0 or below the minimum draw), the limit that
/// bound it is reported while the authorization covers the need (pool or
/// cap); beside a sale part, or when Δ is the whole rest, it is the minimum
/// draw.
#[test]
#[cfg(feature = "borrow-auction")]
fn an_unreserved_delta_reports_the_limit_that_bound_it() {
    use crate::events::CoverDeferReason::{BelowMinimumDraw, LineCap};
    use crate::instructions::debt::cover_outcome::CoverLimit::{PoolShort, Skipped};
    let r = |delta, sale, rest| Room { delta, sale, rest };
    // Pool or cap short, no sale: that limit, not the minimum draw.
    assert_eq!(unreserved_limit(&r(5, 0, Some(PoolShort))), Some(PoolShort));
    assert_eq!(unreserved_limit(&r(0, 0, Some(PoolShort))), Some(PoolShort));
    assert_eq!(
        unreserved_limit(&r(5, 0, Some(Skipped(LineCap)))),
        Some(Skipped(LineCap))
    );
    // A sale part beside a small Δ: the minimum draw (the sale stands).
    assert_eq!(
        unreserved_limit(&r(5, 100, Some(PoolShort))),
        Some(Skipped(BelowMinimumDraw))
    );
    assert_eq!(
        unreserved_limit(&r(5, 100, None)),
        Some(Skipped(BelowMinimumDraw))
    );
    // No room at all: only the sale part.
    assert_eq!(unreserved_limit(&r(0, 100, None)), None);
    // No room because the pool is short, beside a sale part: the pool is
    // named (the sale part stands beside it).
    assert_eq!(
        unreserved_limit(&r(0, 100, Some(PoolShort))),
        Some(PoolShort)
    );
    // Δ is the whole rest, below the minimum: dust.
    assert_eq!(
        unreserved_limit(&r(5, 0, None)),
        Some(Skipped(BelowMinimumDraw))
    );
}

/// The core build has no credit line: nothing owed is `Covered`; any rest
/// waits as `Deferred { BorrowDisabled }` for exactly that rest, never a sale.
#[cfg(not(feature = "borrow-auction"))]
#[test]
fn without_a_line_a_cover_is_covered_or_deferred_never_a_sale() {
    assert!(matches!(no_line_outcome(0), (0, CoverOutcome::Covered)));
    for need in [1, 7, u64::MAX] {
        assert!(matches!(
            no_line_outcome(need),
            (n, CoverOutcome::Deferred { remaining, reason: CoverDeferReason::BorrowDisabled })
                if n == need && remaining == need
        ));
    }
}
