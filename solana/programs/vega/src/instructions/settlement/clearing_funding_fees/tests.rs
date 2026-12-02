use super::*;

const S: i128 = BASE_SCALE;
const LOT: u64 = 10_000;
const P100K: u64 = 100_000_000_000;

/// A market charging `taker_bps` and `maker_bps` (stored in ppm, 1 bp = 100 ppm).
fn market(taker_bps: u16, maker_bps: i16) -> PerpMarket {
    let zero = vec![0u8; PerpMarket::LEN - 8];
    let mut m = <PerpMarket as AnchorDeserialize>::deserialize(&mut zero.as_slice()).unwrap();
    m.taker_fee_ppm = taker_bps * 100;
    m.maker_fee_ppm = maker_bps * 100;
    m
}

/// The ordinary schedule of `market(taker_bps, maker_bps)`.
fn sched(taker_bps: u16, maker_bps: i16) -> FeeSchedule {
    FeeSchedule::ordinary(&market(taker_bps, maker_bps))
}

// Independent oracle: fee atoms of `size × price × bps / (10^4 × BASE_SCALE)`, rounded up for a
// fee and down for a rebate. A rate of `bps` basis points is `100 × bps` ppm.
fn expected(size: u64, price: u64, bps: u16, up: bool) -> u64 {
    let n = u128::from(size) * u128::from(price) * u128::from(bps);
    let d = 10_000u128 * BASE_SCALE as u128;
    u64::try_from(if up { n.div_ceil(d) } else { n / d }).unwrap()
}

fn fees(taker_slot: u64, maker_slot: u64, maker_rebate: bool) -> SlotFees {
    SlotFees {
        taker_slot,
        maker_slot,
        maker_rebate,
    }
}

fn cash(atoms: i128) -> FundingCashState {
    FundingCashState {
        cash_numerator: atoms * S,
        remainder: 0,
    }
}

/// At one price for both slots, a maker-role leg charges the schedule's
/// taker fee (rounded up) and its maker fee or rebate (rebate rounded down).
#[test]
fn charges_priced_at_equal_prices_follows_the_schedule() {
    for (tbps, mbps) in [(35, 15), (35, -5)] {
        let m = market(tbps, mbps);
        for size in [LOT, 1_000_000_000, 1, 333_333] {
            for price in [P100K, 100_040_000_001, 1] {
                assert_eq!(
                    charges_priced(
                        &FeeSchedule::ordinary(&m),
                        size,
                        price,
                        price,
                        FeeRole::Maker
                    )
                    .unwrap(),
                    fees(
                        expected(size, price, tbps, true),
                        expected(size, price, mbps.unsigned_abs(), mbps >= 0),
                        mbps < 0
                    )
                );
            }
        }
    }
}

#[test]
fn charges_priced_taker_role_charges_the_taker_fee_on_both_sides_without_rebate() {
    for mbps in [-5, 0, 15] {
        let m = market(35, mbps);
        for (maker_price, taker_price) in [(P100K, P100K), (100_100_000_000, 100_040_000_000)] {
            let SlotFees {
                taker_slot: tf,
                maker_slot: mf,
                maker_rebate: rebate,
            } = charges_priced(
                &FeeSchedule::ordinary(&m),
                1_000_000,
                maker_price,
                taker_price,
                FeeRole::Taker,
            )
            .unwrap();
            assert_eq!(tf, expected(1_000_000, taker_price, 35, true));
            assert_eq!(mf, expected(1_000_000, maker_price, 35, true));
            assert!(!rebate);
        }
    }
}

#[test]
fn charges_priced_maker_fee_uses_the_maker_price() {
    let (maker_price, taker_price) = (100_100_000_000, 100_040_000_000);
    // Sizes whose products leave a remainder exercise the rounding of each slot.
    for size in [1_000_000, 1, 7_777] {
        let SlotFees {
            taker_slot: tf,
            maker_slot: mf,
            maker_rebate: rebate,
        } = charges_priced(
            &sched(35, 15),
            size,
            maker_price,
            taker_price,
            FeeRole::Maker,
        )
        .unwrap();
        assert_eq!(tf, expected(size, taker_price, 35, true));
        assert_eq!(mf, expected(size, maker_price, 15, true));
        assert!(!rebate);
        let SlotFees {
            taker_slot: tf,
            maker_slot: mf,
            maker_rebate: rebate,
        } = charges_priced(
            &sched(35, -5),
            size,
            maker_price,
            taker_price,
            FeeRole::Maker,
        )
        .unwrap();
        assert_eq!(tf, expected(size, taker_price, 35, true));
        assert_eq!(mf, expected(size, maker_price, 5, false));
        assert!(rebate);
    }
    // 1.0 at 100,100 and 100,040: 15 bps = 150.15 USD, 35 bps = 350.14 USD (atoms are 10^-6 USD).
    let SlotFees {
        taker_slot: tf,
        maker_slot: mf,
        ..
    } = charges_priced(
        &sched(35, 15),
        1_000_000,
        maker_price,
        taker_price,
        FeeRole::Maker,
    )
    .unwrap();
    assert_eq!((tf, mf), (350_140_000, 150_150_000));
    // One atom at about one dollar: the fee rounds up to one atom, a rebate down to zero.
    assert_eq!(
        charges_priced(&sched(35, -5), 1, 1_000_001, 1_000_000, FeeRole::Maker).unwrap(),
        fees(1, 0, true)
    );
    // The maker slot charged as a taker also rounds up.
    assert_eq!(
        charges_priced(&sched(35, -5), 1, 1_000_001, 1_000_000, FeeRole::Taker).unwrap(),
        fees(1, 1, false)
    );
}

#[test]
fn charges_priced_refuses_an_unsupported_market_policy() {
    let over = FeeSchedule {
        taker_ppm: MAX_FEE_PPM + 1,
        maker_ppm: 0,
        designated: false,
    };
    for (m, role) in [(over, FeeRole::Taker), (sched(4, -5), FeeRole::Maker)] {
        let e = format!(
            "{:?}",
            charges_priced(&m, LOT, P100K, P100K, role).expect_err("must refuse")
        );
        assert!(e.contains("Unsupported"), "{e}");
    }
}

#[test]
fn stage_at_par_with_taker_role_never_credits_a_rebate() {
    let m = market(35, -5);
    let (maker_price, taker_price) = (100_100_000_000, 100_040_000_000);
    let size = 1_000_000;
    let tf = expected(size, taker_price, 35, true);
    let mf_as_taker = expected(size, maker_price, 35, true);
    let (mut maker, mut taker) = (cash(1_000_000_000), cash(1_000_000_000));
    let mut agg = 2_000_000_000 * S;
    let next = stage_at_par(
        &FeeSchedule::ordinary(&m),
        size,
        [maker_price, taker_price],
        FeeRole::Taker,
        &mut maker,
        &mut taker,
        None,
        None,
        &mut agg,
        0,
        u64::MAX,
        [0, 0],
    )
    .unwrap();
    assert_eq!(
        maker.cash_numerator,
        (1_000_000_000 - i128::from(mf_as_taker)) * S
    );
    assert_eq!(taker.cash_numerator, (1_000_000_000 - i128::from(tf)) * S);
    assert_eq!(next, tf + mf_as_taker);
    assert_eq!(agg, (2_000_000_000 - i128::from(tf + mf_as_taker)) * S);

    // The same leg with the maker role credits the rebate at the maker's price.
    let rebate = expected(size, maker_price, 5, false);
    let (mut maker, mut taker) = (cash(1_000_000_000), cash(1_000_000_000));
    let mut agg = 2_000_000_000 * S;
    let next = stage_at_par(
        &FeeSchedule::ordinary(&m),
        size,
        [maker_price, taker_price],
        FeeRole::Maker,
        &mut maker,
        &mut taker,
        None,
        None,
        &mut agg,
        0,
        u64::MAX,
        [0, 0],
    )
    .unwrap();
    assert_eq!(
        maker.cash_numerator,
        (1_000_000_000 + i128::from(rebate)) * S
    );
    assert_eq!(next, tf - rebate);

    // A maker slot charged as a taker may leave part of its fee deferred, like any fee payer;
    // with no cash at all it is refused rather than credited.
    let (mut maker, mut taker) = (cash(0), cash(1_000_000_000));
    let mut agg = 1_000_000_000 * S;
    let next = stage_at_par(
        &FeeSchedule::ordinary(&m),
        size,
        [maker_price, taker_price],
        FeeRole::Taker,
        &mut maker,
        &mut taker,
        None,
        None,
        &mut agg,
        0,
        u64::MAX,
        [mf_as_taker, 0],
    )
    .unwrap();
    assert_eq!((maker.cash_numerator, next), (0, tf));
    let (mut maker, mut taker) = (cash(0), cash(1_000_000_000));
    let r = stage_at_par(
        &FeeSchedule::ordinary(&m),
        size,
        [maker_price, taker_price],
        FeeRole::Taker,
        &mut maker,
        &mut taker,
        None,
        None,
        &mut agg,
        0,
        u64::MAX,
        [0, 0],
    );
    assert!(format!("{:?}", r.unwrap_err()).contains("Health"));
}

#[test]
fn stage_at_par_at_equal_prices_with_the_maker_role_matches_stage() {
    for (tbps, mbps) in [(35, 15), (35, -5), (4, 0)] {
        let m = market(tbps, mbps);
        for size in [LOT, 1_000_000_000, 1] {
            let (mut a_m, mut a_t, mut a_agg) = (
                cash(10_000_000_000_000),
                cash(10_000_000_000_000),
                20_000_000_000_000 * S,
            );
            let (mut b_m, mut b_t, mut b_agg) = (a_m, a_t, a_agg);
            let a = stage(
                &m,
                size,
                P100K,
                &mut a_m,
                &mut a_t,
                None,
                None,
                &mut a_agg,
                7,
                u64::MAX,
            )
            .unwrap();
            let b = stage_at_par(
                &FeeSchedule::ordinary(&m),
                size,
                [P100K, P100K],
                FeeRole::Maker,
                &mut b_m,
                &mut b_t,
                None,
                None,
                &mut b_agg,
                7,
                u64::MAX,
                [0, 0],
            )
            .unwrap();
            assert_eq!((a, a_m, a_t, a_agg), (b, b_m, b_t, b_agg));
        }
    }
}

/// At par, fees paid from cross shares (`FeeCash::Cross`, the bound
/// fills' cross legs) give the same cash, aggregate and reserve as from USD
/// cash, and the share buckets move by exactly the atoms. Covers the
/// deferral (`defer`) and a rebate.
#[test]
fn at_par_cross_shares_pay_the_same_as_usd_cash() {
    use crate::instructions::settlement::settlement_phases::RatedCross;
    use crate::math::share_ledger::{Bucket, PoolTotals, PAR};
    for (tbps, mbps, defer) in [
        (35, 15, [0, 0]),
        (35, -5, [0, 0]),
        (4, 0, [0, 2]),
        (35, 15, [3, 1]),
    ] {
        let m = FeeSchedule::ordinary(&market(tbps, mbps));
        for size in [LOT, 1_000_000_000, 1] {
            let (mut a_m, mut a_t, mut a_agg) = (
                cash(10_000_000_000_000),
                cash(20_000_000_000_000),
                30_000_000_000_000 * S,
            );
            let (mut b_m, mut b_t) = (a_m, a_t);
            let a = stage_at_par(
                &m,
                size,
                [P100K, P100K],
                FeeRole::Maker,
                &mut a_m,
                &mut a_t,
                None,
                None,
                &mut a_agg,
                7,
                u64::MAX,
                defer,
            );
            let mut rated = RatedCross::at(PAR);
            let stored = [b_m, b_t].map(|c| Bucket {
                shares: c.cash_numerator,
                usd: 0,
            });
            let (views, mut b_agg) = rated
                .load(
                    stored,
                    PoolTotals {
                        shares: 30_000_000_000_000 * S,
                        usd: 0,
                        carry: 0,
                    },
                )
                .unwrap();
            assert_eq!(
                (views[0], views[1]),
                (b_m.cash_numerator, b_t.cash_numerator)
            );
            let b = stage_in_shares(
                &m,
                size,
                [P100K, P100K],
                FeeRole::Maker,
                FeeCash::Cross(0, &mut b_m),
                FeeCash::Cross(1, &mut b_t),
                None,
                None,
                &mut rated,
                &mut b_agg,
                7,
                u64::MAX,
                defer,
            );
            match (a, b) {
                (Ok(a), Ok(b)) => {
                    assert_eq!(a, b.reserve);
                    assert_eq!((a_m, a_t, a_agg), (b_m, b_t, b_agg));
                    assert_eq!(rated.bucket[0].shares, b_m.cash_numerator);
                    assert_eq!(rated.bucket[1].shares, b_t.cash_numerator);
                }
                (Err(Error::AnchorError(x)), Err(Error::AnchorError(y))) => {
                    assert_eq!(x.error_code_number, y.error_code_number)
                }
                (x, y) => panic!("{tbps}/{mbps} {size}: {x:?} vs {y:?}"),
            }
        }
    }
}

/// The launch rates: taker 350 ppm, maker 150 ppm, designated maker -50 ppm.
fn launch_rules(designated: &[Pubkey]) -> MarketRules {
    use crate::state::market_rules::{DesignatedMaker, MarketStatus, MAX_DESIGNATED_MAKERS};
    let mut makers = [DesignatedMaker::default(); MAX_DESIGNATED_MAKERS];
    for (d, k) in makers.iter_mut().zip(designated) {
        d.trader_account = *k;
    }
    MarketRules {
        status: MarketStatus::Active,
        status_changed_ts: 0,
        tick: 10_000,
        min_notional: 10_000_000,
        customer_cap_bps: 2_000,
        max_fill_deviation_bps: 500,
        max_ioc_lifetime_secs: 60,
        dmm_maker_fee_ppm: -50,
        revision: 0,
        fee_revision: 0,
        designated_count: designated.len() as u8,
        designated: makers,
        mm_window_base_bps: 0,
        mm_window_start_ts: 0,
    }
}

fn launch_market() -> PerpMarket {
    let mut m = market(0, 0);
    m.taker_fee_ppm = 350;
    m.maker_fee_ppm = 150;
    m
}

#[test]
fn designated_rate_applies_only_to_a_listed_maker_slot() {
    let (dmm, other) = (Pubkey::new_unique(), Pubkey::new_unique());
    let m = launch_market();
    let rules = launch_rules(&[dmm]);
    let ordinary = FeeSchedule::ordinary(&m);
    assert_eq!(
        ordinary,
        FeeSchedule {
            taker_ppm: 350,
            maker_ppm: 150,
            designated: false
        }
    );
    assert_eq!(
        FeeSchedule::for_maker(&m, &rules, &dmm),
        FeeSchedule {
            taker_ppm: 350,
            maker_ppm: -50,
            designated: true
        }
    );
    assert_eq!(FeeSchedule::for_maker(&m, &rules, &other), ordinary);
}

/// $100,000 of notional (1 BTC at $100,000): taker $35, maker $15, and a
/// designated maker's $5 rebate.
#[test]
fn launch_rates_charge_the_worked_amounts() {
    let dmm = Pubkey::new_unique();
    let m = launch_market();
    let rules = launch_rules(&[dmm]);
    let size = 1_000_000;
    let ordinary = charges_priced(
        &FeeSchedule::ordinary(&m),
        size,
        P100K,
        P100K,
        FeeRole::Maker,
    )
    .unwrap();
    assert_eq!(ordinary, fees(35_000_000, 15_000_000, false));
    let designated = charges_priced(
        &FeeSchedule::for_maker(&m, &rules, &dmm),
        size,
        P100K,
        P100K,
        FeeRole::Maker,
    )
    .unwrap();
    assert_eq!(designated, fees(35_000_000, 5_000_000, true));
}

/// A designated maker that takes liquidity sits in the taker slot, which is
/// charged the taker rate whoever holds it; and a designated maker crossed as
/// a second taker (both parties took liquidity) pays the taker rate with no
/// rebate.
#[test]
fn a_designated_maker_taking_liquidity_pays_the_taker_rate() {
    let dmm = Pubkey::new_unique();
    let m = launch_market();
    let rules = launch_rules(&[dmm]);
    let size = 1_000_000;
    // Taker slot: the schedule is keyed only on the maker slot's account.
    let other_maker = FeeSchedule::for_maker(&m, &rules, &Pubkey::new_unique());
    assert_eq!(
        charges_priced(&other_maker, size, P100K, P100K, FeeRole::Maker)
            .unwrap()
            .taker_slot,
        35_000_000
    );
    // Maker slot charged as a taker (an internal copy cross).
    let s = FeeSchedule::for_maker(&m, &rules, &dmm);
    assert_eq!(
        charges_priced(&s, size, P100K, P100K, FeeRole::Taker).unwrap(),
        fees(35_000_000, 35_000_000, false)
    );
}

/// Fees round up and rebates round down at the ppm divisor too.
#[test]
fn ppm_rounding_direction() {
    let s = FeeSchedule {
        taker_ppm: 1,
        maker_ppm: -1,
        designated: false,
    };
    // 1 atom of notional ($0.000001) at 1 ppm: the fee is one atom, the rebate zero.
    assert_eq!(
        charges_priced(&s, 1, 1_000_000, 1_000_000, FeeRole::Maker).unwrap(),
        fees(1, 0, true)
    );
    // Exactly 10^6 atoms of notional ($1) at 1 ppm is one atom both ways;
    // one more atom of notional rounds the fee up and the rebate down.
    assert_eq!(
        charges_priced(&s, 1_000_000, 1_000_000, 1_000_000, FeeRole::Maker).unwrap(),
        fees(1, 1, true)
    );
    assert_eq!(
        charges_priced(&s, 1_000_001, 1_000_000, 1_000_000, FeeRole::Maker).unwrap(),
        fees(2, 1, true)
    );
    // The 1% cap and a rebate equal to the taker fee are accepted; above is refused.
    let cap = FeeSchedule {
        taker_ppm: MAX_FEE_PPM,
        maker_ppm: -(MAX_FEE_PPM as i16),
        designated: false,
    };
    assert!(policy(&cap).is_ok());
    for bad in [
        FeeSchedule {
            maker_ppm: -(MAX_FEE_PPM as i16) - 1,
            ..cap
        },
        FeeSchedule {
            taker_ppm: 0,
            maker_ppm: -1,
            ..cap
        },
        FeeSchedule {
            maker_ppm: MAX_FEE_PPM as i16 + 1,
            ..cap
        },
    ] {
        assert!(policy(&bad).is_err(), "{bad:?}");
    }
}
