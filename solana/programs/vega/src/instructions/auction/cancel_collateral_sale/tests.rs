use super::*;

fn lot(target: u64, raised: u64) -> CollateralLot {
    CollateralLot {
        version: vega_liquidity::constants::ACCOUNT_VERSION,
        bump: 0,
        trader_account: Pubkey::default(),
        collateral_mint: Pubkey::default(),
        lot_id: 1,
        kind: LotKind::ForcedUncoveredLoss,
        liquidation_event: Pubkey::default(),
        opened_ts: 0,
        max_discount_bps: 1_500,
        ramp_secs: 7_200,
        haircut_bps: 2_000,
        target_proceeds: target,
        quantity_locked: 15,
        quantity_sold: 0,
        proceeds_total: raised,
        min_price_6dec: 0,
        expiry_ts: 0,
        fills: 0,
        rent_payer: Pubkey::default(),
        collateral_decimals: 6,
        reserved: [0; 31],
    }
}

/// The trigger is cleared when the loss is gone, or below what the lot still
/// has to raise (a deposit paid part of it); a loss at or above the rest of
/// the target keeps the lot.
#[test]
fn trigger_cleared_by_a_paid_or_a_smaller_loss() {
    let l = lot(1_012, 500);
    assert!(trigger_cleared(&l, 0), "loss paid");
    assert!(
        trigger_cleared(&l, 511),
        "below the 512 the lot still needs"
    );
    assert!(!trigger_cleared(&l, 512), "exactly what it still needs");
    assert!(!trigger_cleared(&l, 2_000), "a larger loss");
    // A lot that has raised its target keeps nothing to compare against.
    let done = lot(1_012, 1_100);
    assert!(!trigger_cleared(&done, 1), "rest of target is 0");
    assert!(trigger_cleared(&done, 0));
}

/// The classification clears a forced lot only on outcomes where the line or
/// the pool leaves nothing (or less than the rest of the target) to sell; a
/// missing input (an unusable price, the soft pause, a line refusal) never
/// clears it.
#[test]
fn only_a_smaller_or_no_sale_clears_the_lot() {
    use crate::events::CoverDeferReason as D;
    use crate::instructions::auction::sale_trigger::SaleVerdict;
    use crate::instructions::debt::cover_outcome::CoverOutcome as O;
    let l = lot(400, 0);
    let clears = |outcome| classification_clears(&l, &SaleVerdict { outcome, debt: 0 }, 0);
    let deferred = |reason| {
        Some(O::Deferred {
            remaining: 500,
            reason,
        })
    };
    let sale = |sale| {
        Some(O::SaleRequired {
            remaining: 1_000,
            sale,
        })
    };
    for (outcome, expected) in [
        (None, true),
        (Some(O::Covered), true),
        (
            Some(O::Borrowed {
                drawn: 1,
                reassessed: 0,
            }),
            true,
        ),
        (Some(O::PoolShort { remaining: 500 }), true),
        (deferred(D::BelowMinimumDraw), true),
        (deferred(D::LineCap), true),
        (deferred(D::SaleDisabled), true),
        (sale(399), true),
        (sale(400), false),
        (sale(1_000), false),
        (Some(O::PriceUnavailable), false),
        (deferred(D::SoftPause), false),
        (deferred(D::ReassessDisabled), false),
        (deferred(D::ReserveDisabled), false),
        (deferred(D::BorrowDisabled), false),
        (deferred(D::PoolPaused), false),
        (deferred(D::LineUnavailable), false),
        (deferred(D::LineOtherPool), false),
        (deferred(D::UnconvertedShares), false),
    ] {
        assert_eq!(clears(outcome), expected, "{outcome:?}");
    }
    // Part raised: 150 still to raise.
    let part = lot(400, 250);
    let at = |s| {
        classification_clears(
            &part,
            &SaleVerdict {
                outcome: sale(s),
                debt: 0,
            },
            0,
        )
    };
    assert!(!at(150));
    assert!(at(149));
    // Sale fees due count with the loss: 140 of loss and 10 of fees is
    // exactly the rest, 139 and 10 clears it.
    let with_fees = |s| {
        classification_clears(
            &part,
            &SaleVerdict {
                outcome: sale(s),
                debt: 0,
            },
            10,
        )
    };
    assert!(!with_fees(140));
    assert!(with_fees(139));
}
