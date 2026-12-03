//! The core build's stage table (no `borrow-auction`): no Sale, Repay or
//! LenderLoss stage; a flat account below maintenance whose loss the event
//! cover left goes from Reduce to the insurance fund.
use super::*;
use crate::state::COVER_SETTLED;

const STAGES: [S; 7] = [
    S::Reduce,
    S::Repay,
    S::Sale,
    S::Insurance,
    S::LossAdl,
    S::LenderLoss,
    S::Closed,
];

/// Flat, a deferred cover ran, a 10-atom loss pending, equity below
/// maintenance with it counted: the Reduce → Insurance case.
fn flat_below_mm() -> StageFacts {
    StageFacts {
        equity: -1,
        mm: 500,
        target: 1_000,
        pending_loss: 10,
        flat: true,
        cover_outcome: COVER_DEFERRED,
        ..StageFacts::default()
    }
}

fn refused(from: S, to: S, f: StageFacts) -> Error {
    check_transition(from, to, &f).unwrap_err()
}

#[test]
fn flat_below_maintenance_with_a_loss_goes_from_reduce_to_insurance() {
    assert!(ok(S::Reduce, S::Insurance, flat_below_mm()));
    // Whatever the cover said, once it ran.
    for outcome in [COVER_SETTLED, COVER_POOL_SHORT, COVER_DEFERRED] {
        let f = StageFacts { cover_outcome: outcome, ..flat_below_mm() };
        assert!(ok(S::Reduce, S::Insurance, f), "outcome {outcome}");
    }
}

#[test]
fn reduce_to_insurance_refused_when_any_condition_fails() {
    let base = flat_below_mm();
    let cases = [
        ("positions open", StageFacts { flat: false, ..base }),
        ("no cover since the last fill", StageFacts { cover_outcome: COVER_NONE, ..base }),
        ("no pending loss", StageFacts { pending_loss: 0, ..base }),
        ("at maintenance", StageFacts { equity: 500, ..base }),
        ("above maintenance", StageFacts { equity: 501, ..base }),
        ("a lot open", StageFacts { lots_open: true, ..base }),
        ("collateral left", StageFacts { collateral_left: true, ..base }),
    ];
    for (label, f) in cases {
        assert_eq!(
            refused(S::Reduce, S::Insurance, f),
            error!(LiquidationError::StageConditions),
            "{label}"
        );
    }
    // Just below maintenance still goes.
    assert!(ok(S::Reduce, S::Insurance, StageFacts { equity: 499, ..base }));
}

#[test]
fn a_released_open_leg_keeps_reduce_from_insurance() {
    let f = StageFacts { released_open: true, ..flat_below_mm() };
    assert_eq!(
        refused(S::Reduce, S::Insurance, f),
        error!(LiquidationRecoveryError::ReleasedPositionOpen)
    );
}

#[test]
fn sale_repay_and_lender_loss_are_never_entered_or_left() {
    // Facts under which the full build allows each of these moves.
    let any = [
        flat_below_mm(),
        StageFacts { cover_outcome: COVER_SALE_REQUIRED, ..flat_below_mm() },
        StageFacts {
            pending_loss: 0,
            live_debt: 5,
            loan: LoanFacts { debt: 5, ..LoanFacts::default() },
            repay_now: 5,
            repayable: 5,
            repay_enabled: true,
            repaid_since_fill: true,
            ..flat_below_mm()
        },
    ];
    for f in any {
        for s in STAGES {
            for t in [S::Sale, S::Repay, S::LenderLoss] {
                assert!(!ok(s, t, f), "{s:?} -> {t:?}");
            }
            for t in [S::Sale, S::Repay] {
                assert!(!ok(t, s, f), "{t:?} -> {s:?}");
            }
        }
    }
}

#[test]
fn a_loss_the_line_cannot_cover_is_never_handed_off() {
    // Positions open at the target with SaleRequired: the full build hands it
    // off to a forced sale; the core build has no sale to hand it to.
    let f = StageFacts {
        flat: false,
        equity: 1_000,
        cover_outcome: COVER_SALE_REQUIRED,
        ..flat_below_mm()
    };
    assert!(!ok(S::Reduce, S::Closed, f));
    // A deferred loss at the target still closes, the loss left pending.
    assert!(ok(S::Reduce, S::Closed, StageFacts { cover_outcome: COVER_DEFERRED, ..f }));
}

#[test]
fn the_kept_pairs_are_unchanged() {
    // Insurance → LossAdl once insurance can pay no more.
    let ins = StageFacts { insurance_exhausted: true, ..flat_below_mm() };
    assert!(ok(S::Insurance, S::LossAdl, ins));
    assert!(!ok(S::Insurance, S::LossAdl, flat_below_mm()));
    // Reduce → Reduce when demand left its round below the target.
    let resume = StageFacts { flat: false, demand_missing: true, ..flat_below_mm() };
    assert!(ok(S::Reduce, S::Reduce, resume));
    // No other way into Insurance.
    for s in [S::Insurance, S::LossAdl, S::Closed] {
        assert!(!ok(s, S::Insurance, flat_below_mm()), "{s:?}");
    }
}

#[test]
fn a_flat_account_begins_in_reduce() {
    assert_eq!(
        crate::instructions::liquidation::begin_liquidation::flat_begin_stage(),
        S::Reduce
    );
}
