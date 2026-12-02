use super::*;

const M: Pubkey = Pubkey::new_from_array([7; 32]);
const N: Pubkey = Pubkey::new_from_array([8; 32]);

/// No positive cross cash: the share caps' base is the collateral alone.
const NO_CASH: FundingCashState = FundingCashState {
    cash_numerator: 0,
    remainder: 0,
};

/// Cash units of `usd` whole dollars.
fn cash_usd(usd: u128) -> u128 {
    usd * 1_000_000 * 1_000_000
}

/// 20 whole tokens (6 decimals) at $100 with a 50% haircut: worth 1,000.
fn held() -> (Vec<CollateralQuote>, Vec<FundingCollateralBalance>) {
    (
        vec![CollateralQuote {
            mint: M,
            decimals: 6,
            haircut_bps: 5_000,
            share_bps: 10_000,
            price: Some(100_000_000),
        }],
        vec![FundingCollateralBalance {
            mint: M,
            amount: 20_000_000,
            locked_in_lot: 0,
            proceeds_locked: 0,
            fee_locked: 0,
        }],
    )
}

/// An unfillable lot: debt 900, collateral worth 1,000, a
/// loss of 300. At the full 15% discount ($85) raising 300 sells 3.529412
/// tokens, leaving 16.470588 tokens worth 823.53: below 900, so no lot can
/// open; at 800 owed it can. A lot that cannot raise its target from all it
/// holds (one token, $85 < $300) cannot open either.
#[test]
fn a_forced_sale_fills_only_if_it_raises_the_target_and_keeps_the_debt_covered() {
    let (quotes, balances) = held();
    let unit = vega_liquidity::auction_math::unit_price_6dec(100_000_000, 1_500).unwrap();
    assert_eq!(unit, 85_000_000);
    let target = 300_000_000;
    let fills = |available: u64, debt: u128| {
        sale_fills(
            &quotes, &balances, NO_CASH, M, 6, available, unit, target, debt,
        )
        .unwrap()
    };
    assert_eq!(
        held_value(&quotes, &balances, None, NO_CASH, 0).unwrap(),
        cash_usd(1_000)
    );
    assert_eq!(
        held_value(&quotes, &balances, Some((M, 3_529_412)), NO_CASH, 0).unwrap(),
        cash_usd(823) + 529_400 * 1_000_000,
        "16.470588 tokens left at $50 of haircut value"
    );
    assert!(!fills(20_000_000, cash_usd(900)), "P = 900: not fillable");
    assert!(fills(20_000_000, cash_usd(800)), "P = 800: fillable");
    assert!(fills(20_000_000, 0), "no debt");
    assert!(!fills(1_000_000, 0), "all of it and still short");
    // The boundary to the cash unit: exactly the value left passes.
    let left = held_value(&quotes, &balances, Some((M, 3_529_412)), NO_CASH, 0).unwrap();
    assert!(fills(20_000_000, left));
    assert!(!fills(20_000_000, left + 1));
}

/// The loss a forced sale is for is the cross cash's negative part, in whole
/// atoms rounded up; positive cash is no loss.
#[test]
fn the_uncovered_loss_is_the_cross_loss_rounded_up() {
    assert_eq!(uncovered_loss_atoms(0, 0).unwrap(), 0);
    assert_eq!(uncovered_loss_atoms(5_000_000, 0).unwrap(), 0);
    assert_eq!(uncovered_loss_atoms(-1_012_000_000, 0).unwrap(), 1_012);
    assert_eq!(uncovered_loss_atoms(-1_012_000_001, 0).unwrap(), 1_013);
    assert_eq!(uncovered_loss_atoms(-1, 0).unwrap(), 1);
}

/// The debt-coverage check values collateral as margin does, after the
/// per-mint share caps. A token worth 6,000 capped at 50% and another worth
/// 1,000 uncapped: 7,000 uncapped, but the first counts only half of 7,000,
/// so 4,500 secures the line, and a debt of 6,000 is not covered.
#[test]
fn the_debt_cover_counts_each_mint_only_up_to_its_share() {
    let quote = |mint, share_bps| CollateralQuote {
        mint,
        decimals: 6,
        haircut_bps: 0,
        share_bps,
        price: Some(1_000_000),
    };
    let balance = |mint, amount| FundingCollateralBalance {
        mint,
        amount,
        locked_in_lot: 0,
        proceeds_locked: 0,
        fee_locked: 0,
    };
    let quotes = vec![quote(M, 5_000), quote(N, 10_000)];
    let balances = vec![balance(M, 6_000_000_000), balance(N, 1_000_000_000)];
    assert_eq!(
        held_value(&quotes, &balances, None, NO_CASH, 0).unwrap(),
        cash_usd(4_500),
        "min(6,000, 50% of 7,000) + 1,000"
    );
    // Positive cross cash raises the base the shares are taken of, as in
    // margin: with 1,000 of cash the first counts min(6,000, 4,000).
    let cash = FundingCashState {
        cash_numerator: cash_usd(1_000) as i128,
        remainder: 0,
    };
    assert_eq!(
        held_value(&quotes, &balances, None, cash, 0).unwrap(),
        cash_usd(5_000)
    );
    // Cash the line lent widens nothing: with 1,000 owed the own cash is 0
    // and the first counts min(6,000, 50% of 7,000) again.
    assert_eq!(
        held_value(&quotes, &balances, None, cash, cash_usd(1_000)).unwrap(),
        cash_usd(4_500)
    );
    // A forced sale raising 1 USDaf from N (one token), the loss it pays
    // taking the cross cash to 0: 6,999 left uncapped would cover a debt of
    // 6,000, but min(6,000, 50% of 6,999) + 999 = 4,498.5 does not.
    let unit = 1_000_000;
    let fills = |debt: u128| {
        sale_fills(
            &quotes,
            &balances,
            FundingCashState {
                cash_numerator: -(cash_usd(1) as i128),
                remainder: 0,
            },
            N,
            6,
            1_000_000_000,
            unit,
            1_000_000,
            debt,
        )
        .unwrap()
    };
    assert!(!fills(cash_usd(6_000)), "4,498.5 < 6,000");
    assert!(fills(cash_usd(4_498)));
    assert!(!fills(cash_usd(4_499)));
}

/// `Unfillable` waits for the end of the discount ramp: the forced open
/// tested the full discount, so before it a lot unfillable at the current
/// discount may still be filled later.
#[test]
fn unfillable_waits_for_the_end_of_the_ramp() {
    assert!(!ramp_done(1_000, 600, 1_000).unwrap(), "just opened");
    assert!(
        !ramp_done(1_000, 600, 1_599).unwrap(),
        "one second before the end"
    );
    assert!(ramp_done(1_000, 600, 1_600).unwrap(), "at the end");
    assert!(ramp_done(1_000, 0, 1_000).unwrap(), "no ramp: done at once");
    assert!(
        ramp_done(i64::MAX - 10, 600, 0).is_err(),
        "overflow refused"
    );
}

/// `Unfillable` tries both ends of what a purchase may take. Cash is not
/// credit by itself; it only raises each token's share cap, and only the
/// trader's own cash does (`share × (collateral value + max(0, cash − debt))`),
/// so a sale's leftover cash widens the cap only above what the line owes.
/// A 0-decimal token at $100 with a 50% haircut and a 50% share, 10 units
/// held (value 500, counted 250), a 10% discount ($90 a unit) and a loss of
/// 100: one unit pays 90, all of it to the loss (value 450, cash 0, counted
/// 225); the two units the loss needs pay 180, 80 over the loss (value 400,
/// cash 80, counted min(400, 50% × (400 + own cash))). Owing at least 80,
/// the 80 is not own cash, so the whole need counts 200 and the one unit
/// 225: owing 225 one unit passes and the whole need fails (not unfillable;
/// the forced open, testing the whole need, refuses); owing 225 plus one
/// raw cash unit neither passes and it is unfillable; owing 200 both pass.
#[test]
fn unfillable_needs_both_one_unit_and_the_whole_need_to_fail() {
    let quotes = vec![CollateralQuote {
        mint: M,
        decimals: 0,
        haircut_bps: 5_000,
        share_bps: 5_000,
        price: Some(100_000_000),
    }];
    let balances = vec![FundingCollateralBalance {
        mint: M,
        amount: 10,
        locked_in_lot: 10,
        proceeds_locked: 0,
        fee_locked: 0,
    }];
    let loss = FundingCashState {
        cash_numerator: -(cash_usd(100) as i128),
        remainder: 0,
    };
    let unit = vega_liquidity::auction_math::unit_price_6dec(100_000_000, 1_000).unwrap();
    assert_eq!(unit, 90_000_000);
    let left = 100_000_000; // the loss, in atoms
    assert_eq!(
        vega_liquidity::auction_math::need_quantity(left, 10, unit, 0).unwrap(),
        2
    );
    let held_after = |q: u64| {
        let cost = vega_liquidity::auction_math::cost_atoms(q, unit, 0).unwrap();
        held_value(
            &quotes,
            &balances,
            Some((M, q)),
            with_payment(loss, cost).unwrap(),
            0,
        )
        .unwrap()
    };
    assert_eq!(
        held_after(1),
        cash_usd(225),
        "one unit: no cash left over, half of 450"
    );
    assert_eq!(
        held_after(2),
        cash_usd(240),
        "the whole need: half of 400 + 80"
    );
    let covered = |q: u64, debt: u128| {
        sale_keeps_debt_covered(&quotes, &balances, loss, M, 0, q, unit, debt).unwrap()
    };
    let none_passes =
        |debt: u128| no_fill_passes(&quotes, &balances, loss, M, 0, 10, unit, left, debt).unwrap();
    let opens =
        |debt: u128| sale_fills(&quotes, &balances, loss, M, 0, 10, unit, left, debt).unwrap();

    // Owing 200: both pass; the forced open accepts the lot.
    assert!(covered(1, cash_usd(200)));
    assert!(covered(2, cash_usd(200)));
    assert!(!none_passes(cash_usd(200)), "not unfillable");
    assert!(opens(cash_usd(200)), "the forced open accepts the same lot");
    // Owing 225: one unit passes (exactly covered), the whole need does not
    // (its 80 of leftover cash is all owed to the line).
    assert!(covered(1, cash_usd(225)));
    assert!(!covered(2, cash_usd(225)));
    assert!(!none_passes(cash_usd(225)));
    assert!(!opens(cash_usd(225)));
    // Owing more: nothing passes: unfillable, and the forced open refuses too.
    assert!(none_passes(cash_usd(245)));
    assert!(!opens(cash_usd(245)));
    // The boundary to the cash unit.
    assert!(!none_passes(cash_usd(225)));
    assert!(none_passes(cash_usd(225) + 1));
    // Owing less than the leftover cash, the rest of it is own cash and
    // widens the cap: owing 40, the whole need counts 200 + 20.
    let two = vega_liquidity::auction_math::cost_atoms(2, unit, 0).unwrap();
    let after_two = with_payment(loss, two).unwrap();
    assert_eq!(
        held_value(&quotes, &balances, Some((M, 2)), after_two, cash_usd(40)).unwrap(),
        cash_usd(220)
    );
    // Nothing left to raise, or nothing left to sell: never unfillable.
    assert!(!no_fill_passes(&quotes, &balances, loss, M, 0, 10, unit, 0, cash_usd(490)).unwrap());
    assert!(!no_fill_passes(&quotes, &balances, loss, M, 0, 0, unit, left, cash_usd(490)).unwrap());
    // Whenever the forced open would accept a lot, it is not unfillable.
    for debt in (200..=260).map(cash_usd) {
        if opens(debt) {
            assert!(!none_passes(debt), "debt {debt}");
        }
    }
}

/// A purchase's payment is credited to cross cash as a deposit is.
#[test]
fn a_payment_is_credited_to_cross_cash() {
    let after = with_payment(
        FundingCashState {
            cash_numerator: -5,
            remainder: 3,
        },
        2,
    )
    .unwrap();
    assert_eq!(after.cash_numerator, 2_000_000 - 5);
    assert_eq!(after.remainder, 3);
}

/// Vega's sale kind mirrors vega-liquidity's lot kind one to one, at the
/// same ordinal and name, and each cancel reason maps to the close reason of
/// the same name: an append on one side cannot silently mis-map.
#[test]
fn sale_kinds_and_cancel_reasons_map_one_to_one() {
    use anchor_lang::AnchorSerialize;
    for k in [
        LotKind::ForcedUncoveredLoss,
        LotKind::ForcedLiquidation,
        LotKind::Voluntary,
    ] {
        let v = CollateralSaleKind::from(k);
        assert_eq!(v.try_to_vec().unwrap(), k.try_to_vec().unwrap());
        assert_eq!(format!("{v:?}"), format!("{k:?}"));
    }
    for r in [
        CollateralSaleCancelReason::CancelledByOwner,
        CollateralSaleCancelReason::TriggerCleared,
        CollateralSaleCancelReason::Unfillable,
    ] {
        assert_eq!(format!("{:?}", LotCloseReason::from(r)), format!("{r:?}"));
    }
}
