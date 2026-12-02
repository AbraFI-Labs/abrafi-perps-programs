use super::*;

const TOKEN: u64 = 1_000_000_000;

#[test]
fn recovers_only_what_covers_the_obligations() {
    // 500 USDaf left, 9 decimals at 50 USD, no discount: 10 tokens, worth 500.
    assert_eq!(recovery_units(500_000_000, 50_000_000, 9, 0, 20 * TOKEN).unwrap(), (10 * TOKEN, 500_000_000));
    // A 50% discount: each token is worth 25, so 20 tokens.
    assert_eq!(recovery_units(500_000_000, 50_000_000, 9, 5_000, 30 * TOKEN).unwrap(), (20 * TOKEN, 500_000_000));
    // Never more than held; the value is what the held units are worth.
    assert_eq!(recovery_units(500_000_000, 50_000_000, 9, 0, 3 * TOKEN).unwrap(), (3 * TOKEN, 150_000_000));
    // One atom rounds up to the raw units that cover it (against the trader).
    assert_eq!(recovery_units(1, 50_000_000, 9, 0, TOKEN).unwrap(), (20, 1));
}

#[test]
fn nothing_left_moves_nothing_and_no_value_takes_everything() {
    assert_eq!(recovery_units(0, 50_000_000, 9, 0, 7).unwrap(), (0, 0));
    assert_eq!(recovery_units(1, 50_000_000, 9, 10_000, 7).unwrap(), (7, 0), "a 100% discount");
    assert_eq!(recovery_units(1, 0, 9, 0, 7).unwrap(), (7, 0));
}

#[test]
fn extremes_never_wrap() {
    assert_eq!(recovery_units(u64::MAX, 1, 9, 0, u64::MAX).unwrap().0, u64::MAX);
    assert!(recovery_units(1, 1, 40, 0, 1).is_err(), "decimals beyond u128 refuse");
}

proptest::proptest! {
    #[test]
    fn recovered_value_covers_the_obligation(left in 0u64..1u64 << 50, price in 1u64..1u64 << 40, discount in 0u16..10_000, decimals in 0u8..12, held in 0u64..) {
        let (units, value) = recovery_units(left, price, decimals, discount, held).unwrap();
        proptest::prop_assert!(units <= held);
        let worth = |u: u64| u128::from(u) * u128::from(price) * u128::from(10_000 - discount)
            / (10u128.pow(u32::from(decimals)) * 10_000);
        proptest::prop_assert_eq!(u128::from(value), worth(units));
        // Either the value covers what is left, or every unit moved.
        proptest::prop_assert!(u128::from(value) >= u128::from(left) || units == held);
        // One unit fewer would not cover it (no more than needed).
        if units > 0 && units < held {
            proptest::prop_assert!(worth(units - 1) < u128::from(left));
        }
    }
}

#[test]
fn unpriced_units_move_once_the_feed_is_silent_for_the_threshold() {
    assert!(unvalued_due(0, 3_600, 1).unwrap(), "never published: at once");
    assert!(!unvalued_due(1_000, 3_600, 4_599).unwrap(), "one second short");
    assert!(unvalued_due(1_000, 3_600, 4_600).unwrap(), "at the threshold");
    assert!(unvalued_due(i64::MAX, 3_600, 0).is_err(), "overflow refused, never wrapped");
}
