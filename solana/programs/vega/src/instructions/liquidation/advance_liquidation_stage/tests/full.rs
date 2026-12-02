//! The full build's pairs: Sale, Repay, LenderLoss and the forced-sale
//! hand-off.
use super::*;

/// A deferred cover (a missing input, or shares beside a USD loss that the
/// cover cannot value without the rate) sells only below maintenance with
/// the loss counted; at the target the event closes and the loss stays
/// pending for the ordinary cover.
#[test]
fn a_deferred_cover_sells_only_below_maintenance() {
    let deferred = StageFacts { cover_outcome: COVER_DEFERRED, ..facts() };
    assert!(ok(S::Reduce, S::Closed, deferred), "at the target: closed, loss pending");
    let flat = StageFacts { flat: true, mm: 0, target: 0, ..deferred };
    assert!(!ok(S::Reduce, S::Sale, flat), "at maintenance: never a sale");
    assert!(ok(S::Reduce, S::Closed, flat));
    let below = StageFacts { equity: -1, ..flat };
    assert!(ok(S::Reduce, S::Sale, below));
    assert!(!ok(S::Reduce, S::Closed, below), "below target: not closed");
}

#[test]
fn below_maintenance_with_the_loss_counted_sells_whatever_the_cover_said() {
    let f = StageFacts { flat: true, mm: 0, target: 0, equity: -1, ..facts() };
    assert!(ok(S::Reduce, S::Sale, f));
    assert!(!ok(S::Reduce, S::Closed, f), "below target: not closed");
}

#[test]
fn a_loss_the_line_cannot_cover_is_sold_flat_and_handed_off_open() {
    let open = StageFacts { cover_outcome: COVER_SALE_REQUIRED, ..facts() };
    assert!(ok(S::Reduce, S::Closed, open), "hand-off");
    assert!(!ok(S::Reduce, S::Sale, open), "positions open: not the sale stage");
    let flat = StageFacts { flat: true, mm: 0, target: 0, ..open };
    assert!(ok(S::Reduce, S::Sale, flat));
    assert!(!ok(S::Reduce, S::Closed, flat));
}

fn flat_loan(debt: u128, haircut_credit: u128, counts: bool) -> StageFacts {
    StageFacts {
        flat: true,
        mm: 0,
        target: 0,
        pending_loss: 0,
        equity: -1,
        cover_outcome: crate::state::COVER_SETTLED,
        loan: LoanFacts {
            debt,
            haircut_credit,
            counts,
        },
        ..facts()
    }
}

#[test]
fn a_covered_secured_loan_never_sells() {
    // Collateral counted and the loan within its haircut credit: no sale,
    // even with margin equity below 0 (the flat finish ends the event).
    assert!(!ok(S::Reduce, S::Sale, flat_loan(500, 500, true)));
    // One unit above the credit: the deficit is sold.
    assert!(ok(S::Reduce, S::Sale, flat_loan(501, 500, true)));
}

#[test]
fn a_loan_backed_by_uncounted_collateral_is_sold() {
    // Collateral not counted for margin: the whole loan is the sale target.
    assert!(ok(S::Reduce, S::Sale, flat_loan(500, 500, false)));
    assert!(ok(S::Reduce, S::Sale, flat_loan(1, 0, false)));
    // Equity at 0 or above (USDaf covers the loan): not below MM, no sale.
    assert!(!ok(S::Reduce, S::Sale, StageFacts { equity: 0, ..flat_loan(500, 0, false) }));
}

#[test]
fn a_pending_loss_the_line_cannot_cover_is_sold_even_with_a_secured_loan() {
    let f = StageFacts {
        pending_loss: 10,
        equity: 0,
        cover_outcome: COVER_SALE_REQUIRED,
        ..flat_loan(500, 500, true)
    };
    assert!(ok(S::Reduce, S::Sale, f));
}

#[test]
fn entering_sale_and_the_hand_off_start_a_sale() {
    let open = StageFacts { cover_outcome: COVER_SALE_REQUIRED, ..facts() };
    assert!(starts_a_sale(S::Reduce, S::Closed, &open), "hand-off");
    assert!(starts_a_sale(S::Reduce, S::Sale, &open));
    let flat = StageFacts { flat: true, ..open };
    assert!(!starts_a_sale(S::Reduce, S::Closed, &flat));
    // A pool shortage closes with the loss pending: not a sale.
    assert!(!starts_a_sale(S::Reduce, S::Closed, &facts()));
    assert!(!starts_a_sale(S::Reduce, S::Reduce, &open));
}

/// Flat after a cover, cash left over and a loan: a repayment is due.
fn flat_with_cash_and_a_loan() -> StageFacts {
    StageFacts {
        repay_now: 50,
        repayable: 70,
        ..flat_loan(50_000_000, 0, false)
    }
}

#[test]
fn reduce_enters_repay_when_a_repayment_would_pay() {
    let f = flat_with_cash_and_a_loan();
    assert!(ok(S::Reduce, S::Repay, f));
    // At the target with positions open as well.
    let open = StageFacts { flat: false, equity: 1_000, target: 1_000, ..f };
    assert!(ok(S::Reduce, S::Repay, open));
}

#[test]
fn reduce_to_repay_refused_when_any_condition_fails() {
    let f = flat_with_cash_and_a_loan();
    for (label, g) in [
        ("no cover since the fill", StageFacts { cover_outcome: COVER_NONE, ..f }),
        ("setting off", StageFacts { repay_enabled: false, ..f }),
        ("no debt", StageFacts { loan: LoanFacts::default(), ..f }),
        ("nothing repayable", StageFacts { repayable: 0, repay_now: 0, ..f }),
        ("no headroom", StageFacts { repay_now: 0, ..f }),
        ("below target with positions", StageFacts { flat: false, equity: 999, target: 1_000, ..f }),
    ] {
        assert!(!ok(S::Reduce, S::Repay, g), "{label}");
    }
}

#[test]
fn repay_returns_to_reduce_below_target_with_positions_open_or_on_loan_health() {
    let f = StageFacts { equity: 999, target: 1_000, ..facts() };
    assert!(ok(S::Repay, S::Reduce, f), "margin event with positions open");
    assert!(!ok(S::Repay, S::Reduce, StageFacts { flat: true, ..f }), "a flat margin event never returns");
    assert!(!ok(S::Repay, S::Reduce, StageFacts { equity: 1_000, ..f }), "at the target: the cure finish ends it");
    assert!(ok(S::Repay, S::Reduce, StageFacts { loan_health: true, flat: true, ..f }));
    assert!(!ok(S::Repay, S::Reduce, StageFacts { loan_health: true, equity: 1_000, ..f }));
}

#[test]
fn repay_goes_to_sale_after_a_repayment_with_an_unsecured_loan_left() {
    let after = StageFacts { repaid_since_fill: true, repayable: 0, repay_now: 0, ..flat_with_cash_and_a_loan() };
    assert!(ok(S::Repay, S::Sale, after));
    assert!(!ok(S::Repay, S::Sale, StageFacts { repaid_since_fill: false, ..after }), "before the repayment");
    assert!(!ok(S::Repay, S::Sale, StageFacts { repayable: 1, ..after }), "cash still repayable");
    let secured = StageFacts { loan: LoanFacts { debt: 50, haircut_credit: 50, counts: true }, ..after };
    assert!(!ok(S::Repay, S::Sale, secured), "a secured loan stays");
    // A pool shortage alone with health at maintenance never sells.
    let short = StageFacts { pending_loss: 5, equity: 0, cover_outcome: COVER_POOL_SHORT, ..after };
    assert!(!ok(S::Repay, S::Sale, short));
    assert!(ok(S::Repay, S::Sale, StageFacts { cover_outcome: COVER_SALE_REQUIRED, ..short }));
    assert!(!ok(S::Repay, S::Sale, StageFacts { cover_outcome: COVER_NONE, ..after }), "no cover since the fill");
    // Positions open: never the sale stage, whatever is owed.
    let open = StageFacts { flat: false, equity: 1_000, target: 1_000, ..after };
    assert!(!ok(S::Repay, S::Sale, open), "positions open at the target");
    assert!(!ok(S::Repay, S::Sale, StageFacts { equity: -1, ..open }), "positions open below maintenance");
    assert!(!ok(S::Repay, S::Sale, StageFacts { cover_outcome: COVER_SALE_REQUIRED, pending_loss: 5, ..open }));
}

#[test]
fn repay_closes_after_a_repayment_at_target_with_nothing_owed_beyond_the_collateral() {
    let f = StageFacts {
        repaid_since_fill: true,
        equity: 0,
        loan: LoanFacts::default(),
        ..flat_with_cash_and_a_loan()
    };
    assert!(ok(S::Repay, S::Closed, f));
    assert!(!ok(S::Repay, S::Closed, StageFacts { repaid_since_fill: false, ..f }), "before the repayment");
    assert!(!ok(S::Repay, S::Closed, StageFacts { equity: -1, ..f }), "below target");
    assert!(!ok(S::Repay, S::Closed, StageFacts { pending_loss: 1, ..f }), "loss pending");
    let deficit = StageFacts { loan: LoanFacts { debt: 1, haircut_credit: 0, counts: false }, ..f };
    assert!(!ok(S::Repay, S::Closed, deficit), "a deficit remains");
    let secured = StageFacts { loan: LoanFacts { debt: 10, haircut_credit: 10, counts: true }, ..f };
    assert!(ok(S::Repay, S::Closed, secured), "a secured loan stays");
}

#[test]
fn hand_off_and_sale_wait_for_a_due_repayment() {
    let hand_off = StageFacts { cover_outcome: COVER_SALE_REQUIRED, repay_now: 1, ..facts() };
    assert!(!ok(S::Reduce, S::Closed, hand_off));
    assert!(ok(S::Reduce, S::Closed, StageFacts { repaid_since_fill: true, ..hand_off }));
    let sale = StageFacts { repay_now: 1, ..flat_loan(500, 0, false) };
    assert!(!ok(S::Reduce, S::Sale, sale));
    assert!(ok(S::Reduce, S::Sale, StageFacts { repaid_since_fill: true, ..sale }));
}

#[test]
fn sale_closes_once_every_lot_ended_and_the_loan_is_repaid_or_secured() {
    let f = at_sale();
    assert!(ok(S::Sale, S::Closed, f));
    assert!(!ok(S::Sale, S::Closed, StageFacts { lots_open: true, ..f }), "a lot open");
    let sale_required = StageFacts { pending_loss: 1, cover_outcome: COVER_SALE_REQUIRED, ..f };
    assert!(!ok(S::Sale, S::Closed, sale_required), "a loss the line cannot cover is pending");
    let owed = StageFacts { live_debt: 1, collateral_left: true, ..f };
    assert!(!ok(S::Sale, S::Closed, owed), "loan unpaid, unsecured");
    assert!(ok(S::Sale, S::Closed, StageFacts { live_debt_secured: true, ..owed }), "secured by counted collateral");
}

#[test]
fn restored_claims_keep_the_event_at_sale() {
    let held = StageFacts {
        restored_claims_held: true,
        collateral_left: true,
        ..at_sale()
    };
    let e = check_transition(S::Sale, S::Closed, &held).unwrap_err();
    assert_eq!(e, LiquidationRecoveryError::RestoredClaimsDue.into());
    let healthy = StageFacts {
        pending_loss: 300,
        equity: 100,
        mm: 100,
        ..held
    };
    assert!(
        !ok(S::Sale, S::Closed, healthy),
        "a healthy pool-short loss does not skip them"
    );
    // Other conditions failing keep their own error.
    let e = check_transition(
        S::Sale,
        S::Closed,
        &StageFacts {
            lots_open: true,
            ..held
        },
    )
    .unwrap_err();
    assert_eq!(e, LiquidationError::StageConditions.into());
    // Only the close waits: no other stage is reachable from Sale while
    // units are held.
    assert!(!ok(
        S::Sale,
        S::Insurance,
        StageFacts {
            pending_loss: 1,
            ..held
        }
    ));
    assert!(ok(
        S::Sale,
        S::Closed,
        StageFacts {
            restored_claims_held: false,
            ..held
        }
    ));
}

#[test]
fn recovered_units_still_backing_keep_the_event_at_sale() {
    let backing = StageFacts {
        units_backing: true,
        ..at_sale()
    };
    let e = check_transition(S::Sale, S::Closed, &backing).unwrap_err();
    assert_eq!(e, LiquidationRecoveryError::RecoveredUnitsBacking.into());
    assert!(
        ok(S::Sale, S::Closed, at_sale()),
        "restored or released: the close goes ahead"
    );
}

#[test]
fn a_healthy_pool_short_loss_leaves_sale_for_closed_never_for_a_sale() {
    // At or above maintenance with the loss counted, the loss left by a pool
    // shortage or a deferral waits for the ordinary cover.
    let healthy = StageFacts { pending_loss: 300, equity: 100, mm: 100, collateral_left: true, ..at_sale() };
    assert!(ok(S::Sale, S::Closed, healthy));
    assert!(ok(S::Sale, S::Closed, StageFacts { cover_outcome: COVER_DEFERRED, ..healthy }));
    assert!(!ok(S::Sale, S::Closed, StageFacts { equity: 99, ..healthy }), "below maintenance: sold");
    assert!(!ok(S::Sale, S::Closed, StageFacts { cover_outcome: COVER_SALE_REQUIRED, ..healthy }));
    assert!(!ok(S::Sale, S::Closed, StageFacts { cover_outcome: COVER_NONE, ..healthy }), "no cover ran");
    assert!(!ok(S::Sale, S::Closed, StageFacts { live_debt: 1, ..healthy }), "a loan still to sell for");
    assert!(ok(S::Sale, S::Closed, StageFacts { live_debt: 1, live_debt_secured: true, ..healthy }));
    assert!(!ok(S::Sale, S::Closed, StageFacts { flat: false, ..healthy }));
}

#[test]
fn sale_goes_to_lender_loss_only_when_the_collateral_ran_out_with_the_loan_unpaid() {
    let f = StageFacts { live_debt: 500, ..at_sale() };
    assert!(ok(S::Sale, S::LenderLoss, f));
    assert!(!ok(S::Sale, S::LenderLoss, StageFacts { collateral_left: true, ..f }), "collateral left");
    assert!(!ok(S::Sale, S::LenderLoss, StageFacts { lots_open: true, ..f }), "lot open");
    assert!(!ok(S::Sale, S::LenderLoss, StageFacts { pending_loss: 1, ..f }), "a loss goes to insurance");
    assert!(!ok(S::Sale, S::LenderLoss, StageFacts { live_debt: 0, ..f }), "nothing owed");
    assert!(!ok(S::Sale, S::LenderLoss, StageFacts { flat: false, ..f }), "positions open");
    assert!(
        !ok(S::Sale, S::LenderLoss, StageFacts { live_debt_secured: true, ..f }),
        "a loan the counted collateral secures is never written off"
    );
}

#[test]
fn sale_goes_to_insurance_only_when_the_collateral_ran_out_with_a_loss_pending() {
    let f = StageFacts { pending_loss: 30, ..at_sale() };
    assert!(ok(S::Sale, S::Insurance, f));
    assert!(!ok(S::Sale, S::Insurance, StageFacts { collateral_left: true, ..f }));
    assert!(!ok(S::Sale, S::Insurance, StageFacts { lots_open: true, ..f }));
    assert!(!ok(S::Sale, S::Insurance, StageFacts { pending_loss: 0, ..f }));
    // No other exit from the stages after Sale is built.
    assert!(!ok(S::LenderLoss, S::Closed, f));
    assert!(!ok(S::Insurance, S::LossAdl, f), "insurance can still pay");
}

#[test]
fn a_loan_left_after_insurance_or_loss_adl_goes_to_the_lenders() {
    let f = StageFacts { pending_loss: 0, live_debt: 100, ..at_sale() };
    for from in [S::Insurance, S::LossAdl] {
        assert!(ok(from, S::LenderLoss, f), "{from:?}");
        assert!(!ok(from, S::LenderLoss, StageFacts { pending_loss: 1, ..f }), "a loss still pending");
        assert!(!ok(from, S::LenderLoss, StageFacts { live_debt: 0, ..f }), "nothing owed");
        assert!(!ok(from, S::LenderLoss, StageFacts { live_debt_secured: true, ..f }), "a secured loan");
        assert!(!ok(from, S::LenderLoss, StageFacts { collateral_left: true, ..f }), "collateral to sell");
        assert!(!ok(from, S::LenderLoss, StageFacts { lots_open: true, ..f }), "a lot open");
        assert!(!ok(from, S::LenderLoss, StageFacts { flat: false, ..f }), "positions open");
    }
}

/// A position left open in a market the escape released keeps the event
/// from insurance and loss ADL: the trader's own leg may still cover part
/// of the loss once its prices return. Every other exit is unchanged.
#[test]
fn a_released_open_leg_keeps_insurance_and_loss_adl_from_paying() {
    let released = StageFacts {
        released_open: true,
        pending_loss: 300,
        insurance_exhausted: true,
        ..at_sale()
    };
    for (from, to) in [(S::Sale, S::Insurance), (S::Insurance, S::LossAdl)] {
        let e = check_transition(from, to, &released).unwrap_err();
        assert_eq!(
            e,
            LiquidationRecoveryError::ReleasedPositionOpen.into(),
            "{from:?} -> {to:?}"
        );
        assert!(
            ok(
                from,
                to,
                StageFacts {
                    released_open: false,
                    ..released
                }
            ),
            "{from:?} -> {to:?} without the released leg"
        );
    }
    // Conditions that fail keep their own error.
    let e = check_transition(
        S::Sale,
        S::Insurance,
        &StageFacts {
            lots_open: true,
            ..released
        },
    )
    .unwrap_err();
    assert_eq!(e, LiquidationError::StageConditions.into());
}

/// The lenders' write-off waits for an open released leg as insurance and
/// loss ADL do: every move into LenderLoss is refused while it is open.
#[test]
fn a_released_open_leg_keeps_the_lenders_write_off_waiting() {
    let owed = StageFacts {
        live_debt: 50,
        pending_loss: 0,
        ..at_sale()
    };
    for from in [S::Sale, S::Insurance, S::LossAdl] {
        assert!(ok(from, S::LenderLoss, owed), "{from:?} without the released leg");
        let e = check_transition(
            from,
            S::LenderLoss,
            &StageFacts {
                released_open: true,
                ..owed
            },
        )
        .unwrap_err();
        assert_eq!(e, LiquidationRecoveryError::ReleasedPositionOpen.into(), "{from:?}");
    }
}
