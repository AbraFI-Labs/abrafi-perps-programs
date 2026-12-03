//! The stage table. `shared` holds the pairs both builds keep; `full` the
//! Sale, Repay and LenderLoss pairs and the forced-sale hand-off (built with
//! `borrow-auction`); `core_build` the core build's own pairs (Reduce →
//! Insurance) and that Sale, Repay and LenderLoss are never entered or left.
use super::*;
use LiquidationStage as S;

fn facts() -> StageFacts {
    StageFacts {
        equity: 1_000,
        mm: 500,
        target: 1_000,
        pending_loss: 10,
        flat: false,
        cover_outcome: COVER_POOL_SHORT,
        demand_missing: false,
        loan: LoanFacts::default(),
        repaid_since_fill: false,
        repay_now: 0,
        repayable: 0,
        repay_enabled: true,
        loan_health: false,
        lots_open: false,
        collateral_left: false,
        live_debt: 0,
        live_debt_secured: false,
        insurance_exhausted: false,
        restored_claims_held: false,
        units_backing: false,
        released_open: false,
    }
}

fn ok(from: S, to: S, f: StageFacts) -> bool {
    check_transition(from, to, &f).is_ok()
}

fn at_sale() -> StageFacts {
    StageFacts { flat: true, mm: 0, target: 0, pending_loss: 0, equity: 0, ..facts() }
}

mod shared;
#[cfg(feature = "borrow-auction")]
mod full;
#[cfg(not(feature = "borrow-auction"))]
mod core_build;
