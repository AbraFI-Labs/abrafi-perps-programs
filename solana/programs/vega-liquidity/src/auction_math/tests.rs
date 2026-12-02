use super::*;
use proptest::prelude::*;

const BTC_PRICE: u64 = 100_000_000_000;

#[test]
fn ramp_default_curve() {
    let d = |t: i64| discount_bps(0, t, 1_500, 7_200, 2_000);
    assert_eq!(d(0), 0);
    assert_eq!(d(720), 150);
    assert_eq!(d(3_600), 750);
    assert_eq!(d(7_199), 1_499);
    assert_eq!(d(7_200), 1_500);
    assert_eq!(d(1_000_000), 1_500);
}

#[test]
fn ramp_before_open_is_zero_and_extreme_timestamps_do_not_panic() {
    assert_eq!(discount_bps(100, 50, 1_500, 7_200, 2_000), 0);
    assert_eq!(discount_bps(i64::MAX, i64::MIN, 1_500, 7_200, 2_000), 0);
    assert_eq!(discount_bps(i64::MIN, i64::MAX, 1_500, 7_200, 2_000), 1_500);
}

#[test]
fn discount_rounds_down() {
    // 1,500 * 1 / 7,200 = 0.208 -> 0; 1,500 * 5 / 7,200 = 1.04 -> 1.
    assert_eq!(discount_bps(0, 1, 1_500, 7_200, 2_000), 0);
    assert_eq!(discount_bps(0, 5, 1_500, 7_200, 2_000), 1);
}

#[test]
fn discount_clamps_at_haircut() {
    assert_eq!(discount_bps(0, 7_200, 1_500, 7_200, 1_000), 1_000);
    assert_eq!(discount_bps(0, 3_600, 1_500, 7_200, 500), 500);
    assert_eq!(discount_bps(0, 3_600, 1_500, 7_200, 0), 0);
}

#[test]
fn zero_ramp_gives_clamped_max() {
    assert_eq!(discount_bps(0, 0, 1_500, 0, 2_000), 1_500);
    assert_eq!(discount_bps(0, 0, 1_500, 0, 1_000), 1_000);
}

#[test]
fn unit_price_fixtures() {
    assert_eq!(unit_price_6dec(BTC_PRICE, 0).unwrap(), 100_000_000_000);
    assert_eq!(unit_price_6dec(BTC_PRICE, 200).unwrap(), 98_000_000_000);
    assert_eq!(unit_price_6dec(BTC_PRICE, 400).unwrap(), 96_000_000_000);
    assert_eq!(unit_price_6dec(BTC_PRICE, 150).unwrap(), 98_500_000_000);
    assert_eq!(unit_price_6dec(BTC_PRICE, 750).unwrap(), 92_500_000_000);
    assert_eq!(unit_price_6dec(BTC_PRICE, 1_500).unwrap(), 85_000_000_000);
}

#[test]
fn unit_price_rounds_up() {
    // 1 * 9,999 / 10,000 = 0.9999 -> 1
    assert_eq!(unit_price_6dec(1, 1).unwrap(), 1);
    // 3 * 6,667 / 10,000 = 2.0001 -> 3
    assert_eq!(unit_price_6dec(3, 3_333).unwrap(), 3);
    assert_eq!(unit_price_6dec(5, 10_000).unwrap(), 0);
    // Exact multiple: no spurious +1.
    assert_eq!(unit_price_6dec(10_000, 100).unwrap(), 9_900);
}

#[test]
fn unit_price_rejects_discount_above_100_percent() {
    assert!(unit_price_6dec(BTC_PRICE, 10_001).is_err());
}

#[test]
fn cost_btc_fixture() {
    let price = unit_price_6dec(BTC_PRICE, 200).unwrap();
    assert_eq!(cost_atoms(5_200_000, price, 8).unwrap(), 5_096_000_000);
}

#[test]
fn cost_rounds_up() {
    // 1 atom of an 8-decimal token at $1: 0.01 micro-USD -> 1 atom.
    assert_eq!(cost_atoms(1, 1_000_000, 8).unwrap(), 1);
    assert_eq!(cost_atoms(0, 1_000_000, 8).unwrap(), 0);
    assert_eq!(cost_atoms(100_000_000, 1_000_000, 8).unwrap(), 1_000_000);
    assert_eq!(cost_atoms(100_000_001, 1_000_000, 8).unwrap(), 1_000_001);
}

#[test]
fn cost_rejects_decimals_above_max_and_u64_overflow() {
    assert!(cost_atoms(1, 1, 10).is_err());
    assert!(cost_atoms(u64::MAX, u64::MAX, 0).is_err());
    assert!(cost_atoms(u64::MAX, u64::MAX, 9).is_err());
}

#[test]
fn need_sizing_example() {
    // Whole-unit collateral (0 decimals) at a price of 98 atoms per unit.
    let price = 98;
    assert_eq!(need_quantity(1_012, 15, price, 0).unwrap(), 11);
    assert_eq!(cost_atoms(10, price, 0).unwrap(), 980);
    assert_eq!(cost_atoms(11, price, 0).unwrap(), 1_078);
}

#[test]
fn need_exact_multiple_does_not_overshoot() {
    assert_eq!(need_quantity(980, 15, 98, 0).unwrap(), 10);
    assert_eq!(need_quantity(981, 15, 98, 0).unwrap(), 11);
    assert_eq!(need_quantity(1, 15, 98, 0).unwrap(), 1);
}

#[test]
fn need_caps_at_available_when_short() {
    assert_eq!(need_quantity(1_000_000, 15, 98, 0).unwrap(), 15);
}

#[test]
fn need_zero_target_and_zero_price() {
    assert_eq!(need_quantity(0, 15, 98, 0).unwrap(), 0);
    assert!(need_quantity(10, 15, 0, 0).is_err());
    assert!(cost_atoms(1, 0, 0).is_err());
    assert_eq!(cost_atoms(0, 0, 0).unwrap(), 0);
    assert!(quote_lot(0, 0, 0, 1_500, 7_200, 2_000, 15, Some(10), 0).is_err());
    assert_eq!(need_quantity(10, 0, 98, 0).unwrap(), 0);
}

#[test]
fn need_btc_target_matches_fixture() {
    let price = unit_price_6dec(BTC_PRICE, 200).unwrap();
    let q = need_quantity(5_000_000_000, 100_000_000, price, 8).unwrap();
    // 5,000 USDaf at $98,000 needs 0.05102040... BTC, rounded up to the atom.
    assert_eq!(q, 5_102_041);
    assert!(cost_atoms(q, price, 8).unwrap() >= 5_000_000_000);
    assert!(cost_atoms(q - 1, price, 8).unwrap() < 5_000_000_000);
}

#[test]
fn quote_lot_with_target_and_without() {
    let with = quote_lot(
        BTC_PRICE,
        0,
        1_440,
        1_500,
        7_200,
        2_000,
        100_000_000,
        Some(5_000_000_000),
        8,
    )
    .unwrap();
    assert_eq!(with.discount_bps, 300);
    assert_eq!(with.unit_price_6dec, 97_000_000_000);
    assert_eq!(with.quantity, 5_154_640);
    assert_eq!(with.cost, 5_000_000_800);

    let all = quote_lot(BTC_PRICE, 0, 7_200, 1_500, 7_200, 2_000, 5_200_000, None, 8).unwrap();
    assert_eq!(all.discount_bps, 1_500);
    assert_eq!(all.quantity, 5_200_000);
    assert_eq!(all.cost, 4_420_000_000);
}

#[test]
fn quote_lot_target_above_value_takes_all_available() {
    let q = quote_lot(
        BTC_PRICE,
        0,
        0,
        1_500,
        7_200,
        2_000,
        5_200_000,
        Some(u64::MAX),
        8,
    )
    .unwrap();
    assert_eq!(q.quantity, 5_200_000);
    assert_eq!(q.cost, 5_200_000_000);
}

#[test]
fn no_overflow_at_max_decimals_and_price_with_wide_inputs() {
    assert!(need_quantity(u64::MAX, u64::MAX, 1, 9).is_ok());
    assert!(need_quantity(u64::MAX, u64::MAX, u64::MAX, 9).is_ok());
    assert!(unit_price_6dec(u64::MAX, 0).is_ok());
    assert!(quote_lot(u64::MAX, 0, 0, 1_500, 7_200, 2_000, u64::MAX, None, 9).is_err());
}

#[test]
fn quote_lot_clamps_at_haircut() {
    let q = quote_lot(BTC_PRICE, 0, 7_200, 1_500, 7_200, 1_000, 5_200_000, None, 8).unwrap();
    assert_eq!(q.discount_bps, 1_000);
    assert_eq!(q.unit_price_6dec, 90_000_000_000);
    assert_eq!(q.cost, 4_680_000_000);
}

#[test]
fn quote_lot_price_over_time_end_to_end() {
    let at = |t: i64| {
        quote_lot(
            100_000_000_000,
            0,
            t,
            1_500,
            7_200,
            2_000,
            100_000_000,
            None,
            8,
        )
        .unwrap()
    };
    assert_eq!(at(720).unit_price_6dec, 98_500_000_000);
    assert_eq!(at(3_600).unit_price_6dec, 92_500_000_000);
    assert_eq!(at(7_200).unit_price_6dec, 85_000_000_000);
    assert_eq!(at(3_600).cost, 92_500_000_000);
}

#[test]
fn cost_exact_at_max_decimals_and_high_price() {
    // 1 whole token (1e9 atoms) at about $18.4M (6-decimal price
    // 18_446_744_073_709, near u64::MAX / 1e6).
    let price = 18_446_744_073_709u64;
    assert_eq!(cost_atoms(1_000_000_000, price, 9).unwrap(), price);
    assert_eq!(cost_atoms(1, 1_000_000_000, 9).unwrap(), 1);
}

#[test]
fn curve_start_takes_the_latest_of_open_resume_and_unpause() {
    // Nothing paused since the opening: the opening.
    assert_eq!(curve_start(1_000, 0, 0, 5_000), 1_000);
    // Both pauses lifted before the opening: the opening.
    assert_eq!(curve_start(1_000, 900, 999, 5_000), 1_000);
    // A pause lifted inside the life restarts the curve there.
    assert_eq!(curve_start(1_000, 0, 3_000, 5_000), 3_000);
    assert_eq!(curve_start(1_000, 2_000, 0, 5_000), 2_000);
    // Both lifted at different times: the later one wins.
    assert_eq!(curve_start(1_000, 2_000, 3_000, 5_000), 3_000);
    assert_eq!(curve_start(1_000, 4_000, 3_000, 5_000), 4_000);
    // A Vega unpause time from the future is clamped to now: discount 0.
    assert_eq!(curve_start(1_000, 0, 9_000, 5_000), 5_000);
    assert_eq!(
        discount_bps(
            curve_start(1_000, 0, 9_000, 5_000),
            5_000,
            1_500,
            7_200,
            2_000
        ),
        0
    );
    // A pause lifted exactly at the opening, and at now.
    assert_eq!(curve_start(1_000, 1_000, 1_000, 5_000), 1_000);
    assert_eq!(curve_start(1_000, 0, 5_000, 5_000), 5_000);
    // Extreme values do not panic.
    assert_eq!(
        curve_start(i64::MIN, i64::MIN, i64::MAX, i64::MAX),
        i64::MAX
    );
    assert_eq!(
        curve_start(i64::MAX, i64::MIN, i64::MIN, i64::MIN),
        i64::MAX
    );
}

#[test]
fn curve_restarts_at_zero_after_a_pause_inside_the_ramp() {
    // Half the ramp passed, then a pause; lifted at 5_000 and bought at once.
    let start = curve_start(0, 0, 5_000, 5_000);
    assert_eq!(discount_bps(0, 5_000, 1_500, 7_200, 2_000), 1_041);
    assert_eq!(discount_bps(start, 5_000, 1_500, 7_200, 2_000), 0);
    // Then it ramps again from the restart.
    assert_eq!(discount_bps(start, 5_000 + 3_600, 1_500, 7_200, 2_000), 750);
}

proptest! {
    #[test]
    fn curve_start_never_deepens_the_discount(
        opened in -1_000_000_000i64..=1_000_000_000,
        resumed in -1_000_000_000i64..=1_000_000_000,
        unpaused in -1_000_000_000i64..=2_000_000_000,
        elapsed in 0i64..=1_000_000_000,
        max in 0u16..=10_000,
        ramp in 0u32..=1_000_000,
        haircut in 0u16..=10_000,
    ) {
        let now = opened + elapsed;
        let start = curve_start(opened, resumed, unpaused, now);
        prop_assert!(start >= opened);
        prop_assert!(start >= resumed);
        if resumed <= now {
            prop_assert!(start <= now);
        }
        prop_assert!(
            discount_bps(start, now, max, ramp, haircut)
                <= discount_bps(opened, now, max, ramp, haircut)
        );
    }
}

proptest! {
    #[test]
    fn need_is_minimal_and_sufficient(
        target in 0u64..=u64::MAX,
        available in 0u64..=u64::MAX,
        price in 1u64..=u64::MAX,
        dec in 0u8..=9,
    ) {
        let need = need_quantity(target, available, price, dec).unwrap();
        prop_assert!(need <= available);
        if target == 0 {
            prop_assert_eq!(need, 0);
        } else {
            let all_cost = (available as u128 * price as u128).div_ceil(10u128.pow(dec as u32));
            let all_short = all_cost < target as u128;
            if all_short {
                prop_assert_eq!(need, available);
            } else {
                // Computed in u128: the u64 cost of `need` can overflow only
                // when it is far above the target, which still satisfies >=.
                let c = (need as u128 * price as u128).div_ceil(10u128.pow(dec as u32));
                prop_assert!(c >= target as u128);
                if need > 0 {
                    let c1 = ((need - 1) as u128 * price as u128).div_ceil(10u128.pow(dec as u32));
                    prop_assert!(c1 < target as u128);
                }
            }
        }
    }

    #[test]
    fn need_is_minimal_for_realistic_ranges(
        target in 1u64..=1_000_000_000_000,
        available in 1u64..=1_000_000_000_000_000,
        price in 1u64..=1_000_000_000_000,
        dec in 0u8..=9,
    ) {
        let need = need_quantity(target, available, price, dec).unwrap();
        let cost = cost_atoms(need, price, dec).unwrap();
        if need < available || cost >= target {
            prop_assert!(cost >= target);
            prop_assert!(need >= 1);
            prop_assert!(cost_atoms(need - 1, price, dec).unwrap() < target);
        } else {
            prop_assert_eq!(need, available);
            prop_assert!(cost_atoms(available, price, dec).unwrap() < target);
        }
    }

    #[test]
    fn discount_is_monotone_and_bounded(
        t1 in 0i64..1_000_000,
        dt in 0i64..1_000_000,
        max in 0u16..=2_000,
        ramp in 0u32..=100_000,
        haircut in 0u16..=10_000,
    ) {
        let a = discount_bps(0, t1, max, ramp, haircut);
        let b = discount_bps(0, t1 + dt, max, ramp, haircut);
        prop_assert!(a <= b);
        prop_assert!(b <= max.min(haircut));
    }

    #[test]
    fn unit_price_is_monotone_in_discount_and_never_above_oracle(
        oracle in 0u64..=u64::MAX,
        d1 in 0u16..=10_000,
        d2 in 0u16..=10_000,
    ) {
        let (lo, hi) = if d1 <= d2 { (d1, d2) } else { (d2, d1) };
        let p_lo = unit_price_6dec(oracle, lo).unwrap();
        let p_hi = unit_price_6dec(oracle, hi).unwrap();
        prop_assert!(p_hi <= p_lo && p_lo <= oracle);
    }

    #[test]
    fn cost_is_monotone_in_quantity(
        q1 in 0u64..=1_000_000_000,
        dq in 0u64..=1_000_000_000,
        price in 1u64..=1_000_000_000,
        dec in 0u8..=9,
    ) {
        let a = cost_atoms(q1, price, dec).unwrap();
        let b = cost_atoms(q1 + dq, price, dec).unwrap();
        prop_assert!(a <= b);
    }
}
