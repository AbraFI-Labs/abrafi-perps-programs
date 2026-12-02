use anchor_lang::prelude::*;

use super::close_lot::check_close_reason;
use super::convert_lot::check_convert;
use super::fill_lot::{check_fill_lot, price_fill as price_fill_from, FillQuote};
use super::open_lot::check_open_args;
use super::{ConvertLotArgs, FillLotArgs, OpenLotArgs};
use crate::auction_math::{cost_atoms, need_quantity};
use crate::errors::LiquidityError as E;
use crate::state::{CollateralLot, LotCloseReason, LotKind};

fn code<T: std::fmt::Debug>(r: Result<T>) -> u32 {
    match r.unwrap_err() {
        Error::AnchorError(e) => e.error_code_number,
        e => panic!("{e:?}"),
    }
}

fn c(e: E) -> u32 {
    u32::from(e)
}

const NOW: i64 = 1_000_000;
/// $100 per whole token, 6 decimals.
const PRICE: u64 = 100_000_000;

fn event() -> Pubkey {
    Pubkey::new_from_array([9; 32])
}

fn open(kind: LotKind) -> OpenLotArgs {
    OpenLotArgs {
        interface_version: 1,
        kind,
        target_proceeds: if kind == LotKind::Voluntary {
            0
        } else {
            50_000_000
        },
        quantity: 1_000_000,
        min_price_6dec: 0,
        expiry_ts: 0,
        liquidation_event: if kind == LotKind::ForcedLiquidation {
            event()
        } else {
            Pubkey::default()
        },
        haircut_bps: 1_000,
    }
}

/// A 6-decimal lot opened at `NOW` with a 10% max discount over an hour and
/// a 10% haircut.
fn lot(kind: LotKind, target: u64, locked: u64) -> CollateralLot {
    CollateralLot {
        version: 1,
        bump: 255,
        trader_account: Pubkey::new_unique(),
        collateral_mint: Pubkey::new_unique(),
        lot_id: 7,
        kind,
        liquidation_event: Pubkey::default(),
        opened_ts: NOW,
        max_discount_bps: 1_000,
        ramp_secs: 3_600,
        haircut_bps: 1_000,
        target_proceeds: target,
        quantity_locked: locked,
        quantity_sold: 0,
        proceeds_total: 0,
        min_price_6dec: 0,
        expiry_ts: 0,
        fills: 0,
        rent_payer: Pubkey::new_unique(),
        collateral_decimals: 6,
        reserved: [0; 31],
    }
}

/// A fill of `quantity` priced at `now` with the exact cost.
fn fill(l: &CollateralLot, quantity: u64, now: i64) -> FillLotArgs {
    let d = crate::auction_math::discount_bps(
        l.opened_ts,
        now,
        l.max_discount_bps,
        l.ramp_secs,
        l.haircut_bps,
    );
    let unit = crate::auction_math::unit_price_6dec(PRICE, d).unwrap();
    FillLotArgs {
        interface_version: 1,
        lot_id: l.lot_id,
        quantity,
        oracle_price_6dec: PRICE,
        oracle_ts: now,
        buyer: Pubkey::new_unique(),
        payment: cost_atoms(quantity, unit, l.collateral_decimals).unwrap(),
        vega_unpaused_ts: 0,
    }
}

/// `price_fill` with no pause lifted since the lot opened.
fn price_fill(l: &CollateralLot, f: &FillLotArgs, now: i64) -> Result<FillQuote> {
    price_fill_from(l, f, 0, now)
}

// ------------------------------------------------------------ open

#[test]
fn open_accepts_each_kind() {
    for k in [
        LotKind::ForcedUncoveredLoss,
        LotKind::ForcedLiquidation,
        LotKind::Voluntary,
    ] {
        check_open_args(&open(k), NOW).unwrap();
    }
    // A voluntary lot with a limit price and a future expiry; the haircut at
    // its upper bound.
    let v = OpenLotArgs {
        min_price_6dec: PRICE,
        expiry_ts: NOW + 1,
        haircut_bps: 10_000,
        ..open(LotKind::Voluntary)
    };
    check_open_args(&v, NOW).unwrap();
}

#[test]
fn open_refuses_args_outside_the_kind_rules() {
    let bad =
        |a: OpenLotArgs| assert_eq!(code(check_open_args(&a, NOW)), c(E::InvalidAuctionParams));
    for k in [
        LotKind::ForcedUncoveredLoss,
        LotKind::ForcedLiquidation,
        LotKind::Voluntary,
    ] {
        bad(OpenLotArgs {
            quantity: 0,
            ..open(k)
        });
        bad(OpenLotArgs {
            haircut_bps: 10_001,
            ..open(k)
        });
    }
    for k in [LotKind::ForcedUncoveredLoss, LotKind::ForcedLiquidation] {
        bad(OpenLotArgs {
            target_proceeds: 0,
            ..open(k)
        });
        bad(OpenLotArgs {
            min_price_6dec: 1,
            ..open(k)
        });
        bad(OpenLotArgs {
            expiry_ts: NOW + 10,
            ..open(k)
        });
    }
    // Only a liquidation lot names a liquidation event, and it must.
    bad(OpenLotArgs {
        liquidation_event: event(),
        ..open(LotKind::ForcedUncoveredLoss)
    });
    bad(OpenLotArgs {
        liquidation_event: Pubkey::default(),
        ..open(LotKind::ForcedLiquidation)
    });
    bad(OpenLotArgs {
        liquidation_event: event(),
        ..open(LotKind::Voluntary)
    });
    bad(OpenLotArgs {
        target_proceeds: 1,
        ..open(LotKind::Voluntary)
    });
    // An expiry must lie in the future.
    for expiry in [NOW, NOW - 1, 1] {
        bad(OpenLotArgs {
            expiry_ts: expiry,
            ..open(LotKind::Voluntary)
        });
    }
}

// ------------------------------------------------------------ fill

#[test]
fn fill_identity_and_expiry() {
    let mut l = lot(LotKind::Voluntary, 0, 10_000_000);
    let f = fill(&l, 1_000_000, NOW);
    check_fill_lot(&l, &f, NOW).unwrap();
    assert_eq!(
        code(check_fill_lot(&l, &FillLotArgs { lot_id: 8, ..f }, NOW)),
        c(E::LotMismatch)
    );
    assert_eq!(
        code(check_fill_lot(&l, &FillLotArgs { quantity: 0, ..f }, NOW)),
        c(E::InvalidAuctionParams)
    );
    assert_eq!(
        code(check_fill_lot(
            &l,
            &FillLotArgs {
                buyer: Pubkey::default(),
                ..f
            },
            NOW
        )),
        c(E::InvalidAuctionParams)
    );
    l.expiry_ts = NOW + 10;
    check_fill_lot(&l, &f, NOW + 9).unwrap();
    for t in [NOW + 10, NOW + 11] {
        assert_eq!(code(check_fill_lot(&l, &f, t)), c(E::LotExpired));
    }
}

#[test]
fn fill_price_follows_the_snapshot_and_the_ramp() {
    let l = lot(LotKind::Voluntary, 0, 10_000_000);
    // At opening: no discount, 1 token at $100.
    let f = fill(&l, 1_000_000, NOW);
    assert_eq!(f.payment, 100_000_000);
    assert_eq!(
        price_fill(&l, &f, NOW).unwrap(),
        FillQuote {
            discount_bps: 0,
            unit_price_6dec: PRICE
        }
    );
    // Half way up the ramp: 5% off.
    let f = fill(&l, 1_000_000, NOW + 1_800);
    assert_eq!(f.payment, 95_000_000);
    assert_eq!(price_fill(&l, &f, NOW + 1_800).unwrap().discount_bps, 500);
    // The same payment once the discount has moved one bp (3.6 s per bp).
    assert_eq!(code(price_fill(&l, &f, NOW + 1_804)), c(E::PriceMismatch));
    for payment in [f.payment - 1, f.payment + 1] {
        assert_eq!(
            code(price_fill(&l, &FillLotArgs { payment, ..f }, NOW + 1_800)),
            c(E::PriceMismatch)
        );
    }
    // The discount is clamped at the haircut.
    let mut low = l;
    low.haircut_bps = 200;
    let f = fill(&low, 1_000_000, NOW + 3_600);
    assert_eq!(f.payment, 98_000_000);
    assert_eq!(price_fill(&low, &f, NOW + 3_600).unwrap().discount_bps, 200);
}

#[test]
fn fill_refuses_a_bad_oracle_price() {
    let l = lot(LotKind::Voluntary, 0, 10_000_000);
    let f = fill(&l, 1_000_000, NOW);
    for p in [0, crate::constants::MAX_PRICE_6DEC + 1] {
        assert_eq!(
            code(price_fill(
                &l,
                &FillLotArgs {
                    oracle_price_6dec: p,
                    ..f
                },
                NOW
            )),
            c(E::InvalidPrice)
        );
    }
}

#[test]
fn fill_quantity_rules() {
    let mut l = lot(LotKind::Voluntary, 0, 10_000_000);
    l.quantity_sold = 4_000_000;
    // A quantity whose cost would not fit a u64 is named as too large, not
    // as an overflow.
    let huge = FillLotArgs {
        quantity: u64::MAX,
        payment: u64::MAX,
        ..fill(&l, 1, NOW)
    };
    assert_eq!(code(price_fill(&l, &huge, NOW)), c(E::LotQuantityExceeded));
    // Too large is checked before the price: a wrong payment for it is
    // still too large.
    let f = FillLotArgs {
        payment: 1,
        ..fill(&l, 6_000_001, NOW)
    };
    assert_eq!(code(price_fill(&l, &f, NOW)), c(E::LotQuantityExceeded));
    // Above what is left.
    let f = fill(&l, 6_000_001, NOW);
    assert_eq!(code(price_fill(&l, &f, NOW)), c(E::LotQuantityExceeded));
    // Exactly what is left.
    price_fill(&l, &fill(&l, 6_000_000, NOW), NOW).unwrap();
    // There is no minimum fill: 0.009999 tokens at $100 = 999,900 atoms,
    // under a dollar, is a valid purchase, and so is a single raw unit.
    let f = fill(&l, 9_999, NOW);
    assert_eq!(f.payment, 999_900);
    price_fill(&l, &f, NOW).unwrap();
    let f = fill(&l, 1, NOW);
    assert_eq!(f.payment, 100);
    price_fill(&l, &f, NOW).unwrap();
    // Part of a dust remainder may be bought, not only all of it.
    l.quantity_sold = 10_000_000 - 9_999;
    price_fill(&l, &fill(&l, 9_998, NOW), NOW).unwrap();
    price_fill(&l, &fill(&l, 9_999, NOW), NOW).unwrap();
}

#[test]
fn a_one_unit_fill_pays_at_least_one_atom() {
    // 1 raw unit of a 9-decimal token at $100 is worth 0.1 atom; the buyer
    // pays the whole atom.
    let mut l = lot(LotKind::Voluntary, 0, 10_000_000);
    l.collateral_decimals = 9;
    let f = fill(&l, 1, NOW);
    assert_eq!(f.payment, 1);
    price_fill(&l, &f, NOW).unwrap();
    // Paying nothing for it is a price mismatch, not a free unit.
    assert_eq!(
        code(price_fill(&l, &FillLotArgs { payment: 0, ..f }, NOW)),
        c(E::PriceMismatch)
    );
}

#[test]
fn dust_fills_only_overpay_and_by_less_than_an_atom_each() {
    // Selling 1,000 raw units of a 9-decimal token one unit at a time, at
    // every point of the ramp: the trader receives at least what one fill of
    // the same quantity would raise, and each fill overpays the exact value
    // by less than one atom.
    let mut l = lot(LotKind::Voluntary, 0, 10_000_000);
    l.collateral_decimals = 9;
    let n: u64 = 1_000;
    for now in [NOW, NOW + 1, NOW + 1_800, NOW + 3_599, NOW + 3_600] {
        let whole = fill(&l, n, now);
        let one = fill(&l, 1, now);
        price_fill(&l, &one, now).unwrap();
        let dust_total = one.payment * n;
        assert!(dust_total >= whole.payment, "dust underpays at {now}");
        // Exact value of n units, in thousandths of an atom: n * unit / 10^9
        // atoms = n * unit / 10^6 thousandths.
        let d = crate::auction_math::discount_bps(
            l.opened_ts,
            now,
            l.max_discount_bps,
            l.ramp_secs,
            l.haircut_bps,
        );
        let unit = crate::auction_math::unit_price_6dec(PRICE, d).unwrap() as u128;
        let exact_milli = n as u128 * unit / 1_000_000;
        let paid_milli = dust_total as u128 * 1_000;
        assert!(paid_milli >= exact_milli);
        assert!(paid_milli - exact_milli < n as u128 * 1_000);
    }
}

#[test]
fn fill_limit_price() {
    let mut l = lot(LotKind::Voluntary, 0, 10_000_000);
    l.min_price_6dec = 95_000_000;
    // 5% off at half the ramp: exactly the limit.
    price_fill(&l, &fill(&l, 1_000_000, NOW + 1_800), NOW + 1_800).unwrap();
    // Once the discount moves one more bp, the unit price is below the limit.
    let f = fill(&l, 1_000_000, NOW + 1_804);
    assert_eq!(code(price_fill(&l, &f, NOW + 1_804)), c(E::BelowLimitPrice));
}

#[test]
fn fill_target_rules() {
    // Raise $250 from up to 10 tokens at $100.
    let mut l = lot(LotKind::ForcedUncoveredLoss, 250_000_000, 10_000_000);
    let need = need_quantity(250_000_000, 10_000_000, PRICE, 6).unwrap();
    assert_eq!(need, 2_500_000);
    price_fill(&l, &fill(&l, need, NOW), NOW).unwrap();
    // One atom more than the target needs.
    assert_eq!(
        code(price_fill(&l, &fill(&l, need + 1, NOW), NOW)),
        c(E::LotQuantityExceeded)
    );
    // Part way: $249.9999 raised; the rest needs one atom worth $0.0001.
    l.quantity_sold = 2_499_999;
    l.proceeds_total = 249_999_900;
    price_fill(&l, &fill(&l, 1, NOW), NOW).unwrap();
    assert_eq!(
        code(price_fill(&l, &fill(&l, 2, NOW), NOW)),
        c(E::LotQuantityExceeded)
    );
    // Target reached: nothing more sells.
    l.quantity_sold = 2_500_000;
    l.proceeds_total = 250_000_000;
    assert_eq!(
        code(price_fill(&l, &fill(&l, 1, NOW), NOW)),
        c(E::LotQuantityExceeded)
    );
}

// ------------------------------------------------------------ close

#[test]
fn close_reasons_fit_the_kind_and_state() {
    use LotCloseReason::*;
    let cases = [
        (
            LotKind::ForcedUncoveredLoss,
            [false, false, true, true, false, false],
        ),
        (
            LotKind::ForcedLiquidation,
            [false, false, true, true, true, true],
        ),
        (LotKind::Voluntary, [false, true, false, false, false, false]),
    ];
    for (kind, allowed) in cases {
        let target = if kind == LotKind::Voluntary { 0 } else { 100 };
        let l = lot(kind, target, 10);
        for (reason, ok) in [
            Completed,
            CancelledByOwner,
            TriggerCleared,
            Unfillable,
            LiquidationEnded,
            Expired,
        ]
        .into_iter()
        .zip(allowed)
        {
            let r = check_close_reason(&l, reason);
            if ok {
                r.unwrap();
            } else {
                assert_eq!(code(r), c(E::InvalidAuctionParams), "{kind:?} {reason:?}");
            }
        }
    }
    // Completed: all sold, or the target raised; an uncovered-loss lot also
    // once it has sold something (Vega closes it when the loss is paid).
    let mut v = lot(LotKind::Voluntary, 0, 10);
    v.quantity_sold = 3;
    v.proceeds_total = 99;
    assert_eq!(
        code(check_close_reason(&v, Completed)),
        c(E::InvalidAuctionParams)
    );
    v.quantity_sold = 10;
    check_close_reason(&v, Completed).unwrap();
    let mut f = lot(LotKind::ForcedUncoveredLoss, 100, 10);
    assert_eq!(
        code(check_close_reason(&f, Completed)),
        c(E::InvalidAuctionParams),
        "nothing sold"
    );
    f.quantity_sold = 3;
    f.proceeds_total = 99;
    check_close_reason(&f, Completed).unwrap();
    f.proceeds_total = 100;
    check_close_reason(&f, Completed).unwrap();
    f.proceeds_total = 101;
    check_close_reason(&f, Completed).unwrap();
    // A liquidation lot too: Vega's word that what it sold for is paid.
    let mut l = lot(LotKind::ForcedLiquidation, 100, 10);
    assert_eq!(
        code(check_close_reason(&l, Completed)),
        c(E::InvalidAuctionParams),
        "nothing sold"
    );
    l.quantity_sold = 1;
    l.proceeds_total = 5;
    check_close_reason(&l, Completed).unwrap();
}

// ------------------------------------------------------------ convert

#[test]
fn convert_rules() {
    let args = ConvertLotArgs {
        interface_version: 1,
        lot_id: 7,
        liquidation_event: event(),
        target_proceeds: 1,
        quantity: 5,
    };
    let mut l = lot(LotKind::Voluntary, 0, 10);
    l.quantity_sold = 5;
    check_convert(&l, &args).unwrap();
    check_convert(&lot(LotKind::ForcedUncoveredLoss, 100, 10), &args).unwrap();
    assert_eq!(
        code(check_convert(
            &lot(LotKind::ForcedLiquidation, 100, 10),
            &args
        )),
        c(E::LotNotConvertible)
    );
    assert_eq!(
        code(check_convert(&l, &ConvertLotArgs { lot_id: 6, ..args })),
        c(E::LotMismatch)
    );
    for bad in [
        ConvertLotArgs {
            liquidation_event: Pubkey::default(),
            ..args
        },
        ConvertLotArgs {
            target_proceeds: 0,
            ..args
        },
        ConvertLotArgs {
            quantity: 0,
            ..args
        },
        // Fewer than already sold.
        ConvertLotArgs {
            quantity: 4,
            ..args
        },
    ] {
        assert_eq!(code(check_convert(&l, &bad)), c(E::InvalidAuctionParams));
    }
}

/// A pause lifted inside the lot's life restarts its curve, whichever
/// program's pause it was; the later one wins, a Vega unpause time from the
/// future is clamped to now, and an old quote at the deeper discount is
/// refused.
#[test]
fn fill_prices_from_the_curve_start() {
    let l = lot(LotKind::Voluntary, 0, 10_000_000);
    let half = NOW + i64::from(l.ramp_secs) / 2;
    let deep = fill(&l, 1_000_000, half);
    assert!(price_fill(&l, &deep, half).unwrap().discount_bps > 0);
    // Vega's pause lifted at `half`: the curve is at 0 there.
    let restarted = FillLotArgs {
        vega_unpaused_ts: half,
        ..fill(&l, 1_000_000, NOW)
    };
    assert_eq!(
        price_fill_from(&l, &restarted, 0, half)
            .unwrap()
            .discount_bps,
        0
    );
    assert_eq!(
        code(price_fill_from(
            &l,
            &FillLotArgs {
                vega_unpaused_ts: half,
                ..deep
            },
            0,
            half
        )),
        c(E::PriceMismatch),
        "a quote on the old curve"
    );
    // vega-liquidity's own resumption restarts it the same way.
    assert_eq!(
        code(price_fill_from(&l, &deep, half, half)),
        c(E::PriceMismatch)
    );
    assert_eq!(
        price_fill_from(&l, &fill(&l, 1_000_000, NOW), half, half)
            .unwrap()
            .discount_bps,
        0
    );
    // From the future: clamped to now, discount 0.
    let future = FillLotArgs {
        vega_unpaused_ts: i64::MAX,
        ..fill(&l, 1_000_000, NOW)
    };
    assert_eq!(
        price_fill_from(&l, &future, 0, half).unwrap().discount_bps,
        0
    );
    // Before the opening or 0: ignored.
    let before = FillLotArgs {
        vega_unpaused_ts: NOW - 1,
        ..deep
    };
    assert_eq!(
        price_fill_from(&l, &before, 0, half).unwrap(),
        price_fill(&l, &deep, half).unwrap()
    );
}
