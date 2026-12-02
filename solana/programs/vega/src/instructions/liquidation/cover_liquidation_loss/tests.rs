use super::*;

const ATOM: i128 = 1_000_000 * 1_000_000;

#[test]
fn a_draw_moves_cash_and_debt_together() {
    // 5 atoms drawn from R, 3 by the reassessment: cash +8 atoms, equity flat.
    let (e, debt, p, r) = snapshot_after_cover(-10 * ATOM, 100, 2, 6, 8 * ATOM, 5, 3).unwrap();
    assert_eq!(e, -10 * ATOM);
    assert_eq!(debt, 100 + 8_000_000);
    assert_eq!((p, r), (10, 1));
}

#[test]
fn an_applied_gain_raises_equity() {
    // 4 atoms of own gain applied, nothing drawn.
    let (e, debt, p, r) = snapshot_after_cover(-10 * ATOM, 0, 0, 0, 4 * ATOM, 0, 0).unwrap();
    assert_eq!((e, debt, p, r), (-6 * ATOM, 0, 0, 0));
}

#[test]
fn overflow_fails_closed() {
    assert!(snapshot_after_cover(i128::MIN, 0, 0, 0, 0, 1, 0).is_err());
    assert!(snapshot_after_cover(0, 0, u64::MAX, 0, 0, 1, 0).is_err());
    assert!(snapshot_after_cover(0, 0, 0, 0, 0, u64::MAX, 1).is_err());
}

#[test]
fn only_a_line_that_cannot_grow_records_a_sale() {
    use crate::instructions::debt::cover_outcome::CoverOutcome;
    assert_eq!(outcome_code(&CoverOutcome::Covered), COVER_SETTLED);
    assert_eq!(outcome_code(&CoverOutcome::PriceUnavailable), COVER_DEFERRED);
}

#[test]
fn a_draw_above_the_snapshot_reservation_fails_closed() {
    let e = snapshot_after_cover(0, 0, 0, 5, 6 * ATOM, 6, 0).unwrap_err();
    assert_eq!(e, LiquidationError::SnapshotReservationMismatch.into());
    // Exactly the reservation: it is all drawn.
    let (_, _, p, r) = snapshot_after_cover(0, 0, 0, 5, 5 * ATOM, 5, 0).unwrap();
    assert_eq!((p, r), (5, 0));
    // A reassessment's new reservation is drawn whole: R is unchanged.
    let (_, _, p, r) = snapshot_after_cover(0, 0, 0, 5, 7 * ATOM, 0, 7).unwrap();
    assert_eq!((p, r), (7, 5));
}

#[test]
#[cfg(feature = "borrow-auction")]
fn reassessment_reads_the_snapshot_instead_of_the_accounts() {
    use crate::instructions::debt::cover_pending_loss::snapshot_margin;
    use crate::instructions::debt::debt_margin::LineMargin;
    use crate::math::clearing_funding::FundingCashState;
    use crate::state::{
        config::COLLATERAL_RECOGNITION_OFF, SnapshotData, SnapshotMarket, SnapshotMint,
    };
    // One USD in exact units and in cash units.
    const USD: i128 = 1_000_000_000_000_000_000;
    const USD_CASH: i128 = 1_000_000_000_000;
    let mut s = SnapshotData {
        im: 5_400 * USD as u128,
        mm: 3_240 * USD as u128,
        markets: vec![
            SnapshotMarket {
                cross: true,
                upnl: -8_000 * USD,
                ..SnapshotMarket::default()
            },
            // An isolated leg stands on its compartment: never counted.
            SnapshotMarket {
                cross: false,
                upnl: -1_000_000 * USD,
                ..SnapshotMarket::default()
            },
        ],
        mints: vec![SnapshotMint {
            value: 2_000 * USD_CASH as u128,
            share_bps: 10_000,
            ..SnapshotMint::default()
        }],
        collateral_counts: false,
        ..SnapshotData::default()
    };
    let cash = FundingCashState {
        cash_numerator: 11_000 * USD_CASH,
        remainder: 0,
    };
    let line = LineMargin::none(COLLATERAL_RECOGNITION_OFF);
    let m = snapshot_margin(&s, cash, &line).unwrap();
    assert_eq!((m.equity, m.required, m.maintenance), (3_000 * USD, 5_400 * USD, 3_240 * USD));
    // With collateral counted, its haircut value adds.
    s.collateral_counts = true;
    let m = snapshot_margin(&s, cash, &line).unwrap();
    assert_eq!(m.equity, 5_000 * USD);
    // The line's debt comes off.
    let owed = LineMargin {
        debt: 1_000 * USD_CASH as u128,
        ..LineMargin::none(COLLATERAL_RECOGNITION_OFF)
    };
    assert_eq!(snapshot_margin(&s, cash, &owed).unwrap().equity, 4_000 * USD);
    // Requirements beyond i128: fail closed.
    s.im = u128::MAX;
    assert!(snapshot_margin(&s, cash, &line).is_err());
}
