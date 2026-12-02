use super::*;
use crate::errors::{LiquidationError, LiquidationRecoveryError};
use crate::state::{CLAIMANT_NONE, HELD_CLAIM_SEED};

fn err<T: std::fmt::Debug>(r: Result<T>) -> Error {
    r.unwrap_err()
}

#[test]
fn the_window_needs_the_event_closed_and_the_trader_free() {
    let mut c = FundingCash::default();
    // Never locked, never held: open.
    require_held_window(&c, 4, 100).unwrap();
    // Still the open event.
    c.liquidation_event_seq = 4;
    assert_eq!(
        err(require_held_window(&c, 4, 100)),
        LiquidationRecoveryError::HeldEventOpen.into()
    );
    // A newer event locks the trader.
    c.liquidation_event_seq = 5;
    assert_eq!(
        err(require_held_window(&c, 4, 100)),
        LiquidationError::EventLocked.into()
    );
    // Held before one.
    c.liquidation_event_seq = 0;
    c.hold_until_ts = 101;
    assert_eq!(
        err(require_held_window(&c, 4, 100)),
        LiquidationError::LiquidationHold.into()
    );
    require_held_window(&c, 4, 101).unwrap();
}

#[test]
fn only_released_records_with_units_are_held() {
    let mut r = RecoveredCollateral {
        claimant: CLAIMANT_NONE,
        units: 5,
        ..Default::default()
    };
    assert_eq!(
        err(require_held_units(&r)),
        LiquidationRecoveryError::UnitsNotHeld.into()
    );
    r.claimant = CLAIMANT_INSURANCE;
    require_held_units(&r).unwrap();
    r.units = 0;
    assert_eq!(
        err(require_held_units(&r)),
        LiquidationError::NothingToRecover.into()
    );
}

#[test]
fn a_purchase_takes_no_more_than_the_claim_needs() {
    // $100 a whole token (0 decimals), $150 owed: 2 units raise it ($200).
    let usd = 1_000_000;
    require_held_quantity(1, 150 * usd, 10, 100_000_000, 0).unwrap();
    require_held_quantity(2, 150 * usd, 10, 100_000_000, 0).unwrap();
    assert_eq!(
        err(require_held_quantity(3, 150 * usd, 10, 100_000_000, 0)),
        LiquidationRecoveryError::HeldSaleQuantity.into()
    );
    // Exactly owed: no overshoot unit.
    require_held_quantity(2, 200 * usd, 10, 100_000_000, 0).unwrap();
    assert!(require_held_quantity(3, 200 * usd, 10, 100_000_000, 0).is_err());
    // Never more than the record holds, even when the claim needs more.
    require_held_quantity(10, 10_000 * usd, 10, 100_000_000, 0).unwrap();
    assert_eq!(
        err(require_held_quantity(11, 10_000 * usd, 10, 100_000_000, 0)),
        LiquidationRecoveryError::HeldSaleQuantity.into()
    );
    // Nothing owed: settled.
    assert_eq!(
        err(require_held_quantity(1, 0, 10, 100_000_000, 0)),
        LiquidationRecoveryError::HeldClaimSettled.into()
    );
    // One atom owed: one raw unit.
    assert_eq!(held_sale_limit(1, 10, 100_000_000, 0).unwrap(), 1);
    // A zero price is refused, never a free sale.
    assert!(held_sale_limit(1, 10, 0, 0).is_err());
}

#[test]
fn claim_binding_checks_address_and_fields() {
    let (pool, trader) = (Pubkey::new_unique(), Pubkey::new_unique());
    let (key, bump) = Pubkey::find_program_address(
        &[
            HELD_CLAIM_SEED,
            pool.as_ref(),
            trader.as_ref(),
            &7u64.to_le_bytes(),
        ],
        &crate::ID,
    );
    let c = HeldClaim {
        version: HELD_CLAIM_VERSION,
        bump,
        trader_account: trader,
        pool,
        event_seq: 7,
        ..Default::default()
    };
    bind_held_claim(&key, &c, &pool, &trader, 7).unwrap();
    let mismatch: Error = LiquidationRecoveryError::HeldClaimMismatch.into();
    assert_eq!(err(bind_held_claim(&key, &c, &pool, &trader, 8)), mismatch);
    assert_eq!(
        err(bind_held_claim(&key, &c, &Pubkey::new_unique(), &trader, 7)),
        mismatch
    );
    assert_eq!(
        err(bind_held_claim(
            &Pubkey::new_unique(),
            &c,
            &pool,
            &trader,
            7
        )),
        mismatch
    );
    let old = HeldClaim {
        version: 0,
        ..c.clone()
    };
    assert_eq!(
        err(bind_held_claim(&key, &old, &pool, &trader, 7)),
        mismatch
    );
}

/// The held curve starts at the latest of the opening and every recorded
/// end of a block on all buyers, each clamped to `now`.
#[test]
fn the_held_curve_restarts_after_every_block() {
    // Nothing since the opening.
    assert_eq!(held_curve_start(100, 0, 0, 0, 0, 500), 100);
    // Each block's end restarts it on its own.
    assert_eq!(
        held_curve_start(100, 300, 0, 0, 0, 500),
        300,
        "auctions resumed"
    );
    assert_eq!(
        held_curve_start(100, 0, 300, 0, 0, 500),
        300,
        "global pause lifted"
    );
    assert_eq!(
        held_curve_start(100, 0, 0, 300, 0, 500),
        300,
        "sale stage lifted"
    );
    assert_eq!(
        held_curve_start(100, 0, 0, 0, 300, 500),
        300,
        "lock or hold ended"
    );
    // The latest wins; ends before the opening change nothing.
    assert_eq!(held_curve_start(100, 200, 250, 400, 350, 500), 400);
    assert_eq!(held_curve_start(100, 50, 60, 70, 80, 500), 100);
    // A time from the future is clamped to now: no deeper discount.
    assert_eq!(held_curve_start(100, 0, 0, 900, 0, 500), 500);
    assert_eq!(held_curve_start(100, 0, 0, 0, 900, 500), 500);
}

proptest::proptest! {
    /// A later recorded end never deepens the discount, and the start never
    /// precedes the opening nor (for an opening in the past) passes `now`.
    #[test]
    fn a_block_never_deepens_the_held_discount(
        opened in 0i64..1_000_000,
        resumed in 0i64..2_000_000,
        unpaused in 0i64..2_000_000,
        sale in 0i64..2_000_000,
        unblocked in 0i64..2_000_000,
        later in 0i64..1_000_000,
        elapsed in 0i64..1_000_000,
    ) {
        let now = opened + elapsed;
        let s = held_curve_start(opened, resumed, unpaused, sale, unblocked, now);
        proptest::prop_assert!(s >= opened && s >= sale.min(now) && s >= unblocked.min(now));
        let base = curve_start(opened, resumed, unpaused, now);
        proptest::prop_assert!(s >= base);
        let s2 = held_curve_start(opened, resumed, unpaused, sale + later, unblocked, now);
        let d = |start| vega_liquidity::auction_math::discount_bps(start, now, 1_000, 3_600, 2_000);
        proptest::prop_assert!(d(s2) <= d(s));
    }
}

/// The blocks a cancel names, in order: the sale-stage pause, the lock,
/// the hold.
#[test]
fn held_buys_blocked_by_stage_pause_lock_or_hold() {
    let mut c = FundingCash::default();
    assert_eq!(held_buy_blocked(0, &c, 100), None);
    assert_eq!(
        held_buy_blocked(PAUSE_SALE_STAGE, &c, 100),
        Some(HeldSaleBlock::StagePaused)
    );
    assert_eq!(
        held_buy_blocked(!PAUSE_SALE_STAGE, &c, 100),
        None,
        "other bits"
    );
    c.liquidation_event_seq = 9;
    assert_eq!(
        held_buy_blocked(0, &c, 100),
        Some(HeldSaleBlock::TraderLocked)
    );
    c.liquidation_event_seq = 0;
    c.hold_until_ts = 101;
    assert_eq!(
        held_buy_blocked(0, &c, 100),
        Some(HeldSaleBlock::TraderHeld)
    );
    assert_eq!(
        held_buy_blocked(0, &c, 101),
        None,
        "the hold ends at hold_until_ts"
    );
}
