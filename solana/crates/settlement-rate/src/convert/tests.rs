use super::*;
use proptest::prelude::*;

const R105: u64 = 1_050_000_000;
const R106: u64 = 1_060_000_000;

/// The design note's worked examples, amounts in 6-decimal atoms.
#[test]
fn worked_examples() {
    // Example 2: a $105 loss is 100 shares at 1.05, 99.056604 at 1.06.
    assert_eq!(usd_to_shares_ceil(105_000_000, R105), Some(100_000_000));
    assert_eq!(usd_to_shares_ceil(105_000_000, R106), Some(99_056_604));
    // Example 3: the matching gain pays 99.056603 (one atom of dust).
    assert_eq!(usd_to_shares_floor(105_000_000, R106), Some(99_056_603));
    // Example 4: a $5 fee is 4.761905 shares; a $1 rebate 0.952380.
    assert_eq!(usd_to_shares_ceil(5_000_000, R105), Some(4_761_905));
    assert_eq!(usd_to_shares_floor(1_000_000, R105), Some(952_380));
    // Example 5: insurance pays 26.190477 shares for $27.50.
    assert_eq!(usd_to_shares_ceil(27_500_000, R105), Some(26_190_477));
    // Example 6: $8,820 at 1.0512345 is 8,390.135598 shares.
    assert_eq!(
        usd_to_shares_ceil(8_820_000_000, 1_051_234_500),
        Some(8_390_135_598)
    );
    // Example 7: draw 476.190477 shares, principal $500.000001; repay 476.204035.
    assert_eq!(usd_to_shares_ceil(500_000_000, R105), Some(476_190_477));
    assert_eq!(shares_to_usd_ceil(476_190_477, R105), Some(500_000_001));
    assert_eq!(
        usd_to_shares_ceil(504_109_591, 1_058_600_000),
        Some(476_204_035)
    );
    // Example 11: 1,000 shares at the live rate are $1,047.413367.
    assert_eq!(
        shares_to_usd_floor(1_000_000_000, 1_047_413_367),
        Some(1_047_413_367)
    );
}

/// One unit owed rounds up to one share unit; one unit received
/// rounds to 0.
#[test]
fn single_units() {
    assert_eq!(usd_to_shares_ceil(1, R105), Some(1));
    assert_eq!(usd_to_shares_floor(1, R105), Some(0));
    assert_eq!(usd_to_shares_ceil(0, R105), Some(0));
    assert_eq!(shares_to_usd_floor(1, R105), Some(1));
    assert_eq!(shares_to_usd_floor(1, 999_999_999), Some(0));
    assert_eq!(shares_to_usd_ceil(1, 999_999_999), Some(1));
}

#[test]
fn zero_rate_and_overflow() {
    assert_eq!(usd_to_shares_ceil(1, 0), None);
    assert_eq!(usd_to_shares_floor(1, 0), None);
    assert_eq!(shares_to_usd_floor(1, 0), None);
    assert_eq!(shares_to_usd_ceil(1, 0), None);
    assert_eq!(usd_to_shares_ceil(u128::MAX, R105), None);
    assert_eq!(usd_to_shares_floor(u128::MAX, R105), None);
    assert_eq!(shares_to_usd_floor(u128::MAX, R105), None);
    assert_eq!(shares_to_usd_ceil(u128::MAX, R105), None);
    // Any u64 atom amount and the 1e-12 exact scale fit.
    assert!(usd_to_shares_ceil(u128::from(u64::MAX) * 1_000_000, 1).is_some());
}

#[test]
fn staking_quote_refusals() {
    assert_eq!(stake_shares(0, 1, 1, 1_000_000), None);
    assert_eq!(unstake_assets(0, 1, 1, 1_000_000), None);
    assert_eq!(unstake_assets(2, 10, 1, 1_000_000), None);
    assert_eq!(unstake_assets(1, 0, u64::MAX, 1_000_000), None);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(5_000))]

    /// Ceil is floor or floor + 1; paying ceil shares always covers the USD,
    /// receiving floor shares never exceeds it.
    #[test]
    fn prop_rounding_brackets(usd in 0u128..=u128::from(u64::MAX) * 1_000_000, rate in 1u64..=100 * 1_000_000_000) {
        let c = usd_to_shares_ceil(usd, rate).unwrap();
        let f = usd_to_shares_floor(usd, rate).unwrap();
        prop_assert!(c == f || c == f + 1);
        prop_assert!(c * u128::from(rate) >= usd * 1_000_000_000);
        prop_assert!(f * u128::from(rate) <= usd * 1_000_000_000);
        prop_assert!(shares_to_usd_ceil(c, rate).unwrap() >= usd);
        prop_assert!(shares_to_usd_floor(f, rate).unwrap() <= usd);
    }

    /// One rate per instruction: a loss L absorbed by the loser (ceil) frees
    /// at least what the winner's gain L is paid (floor).
    #[test]
    fn prop_pair_legs_never_create_a_deficit(usd in 0u128..=u128::from(u64::MAX), rate in 1u64..=100 * 1_000_000_000) {
        prop_assert!(usd_to_shares_ceil(usd, rate).unwrap() >= usd_to_shares_floor(usd, rate).unwrap());
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(5_000))]

    /// A stake, an unstake request (burn plus escrow of its USDaf) or a
    /// restake between two Vega reads never lowers the rate: the staking
    /// program rounds every quote down, in the pool's favour.
    #[test]
    fn prop_staking_never_lowers_the_rate(
        vault in 1u64..=1_000_000_000_000_000,
        supply in 1u64..=1_000_000_000_000_000,
        amount in 1u64..=1_000_000_000_000,
    ) {
        let o = 1_000_000;
        let before = crate::guard::read_rate(vault, supply, o).ok();
        if let Some(shares) = stake_shares(amount, vault, supply, o) {
            let after = crate::guard::read_rate(vault + amount, supply + shares, o).ok();
            prop_assert!(after >= before, "stake {amount}: {before:?} -> {after:?}");
        }
        let burn = amount.min(supply);
        if let Some(assets) = unstake_assets(burn, vault, supply, o) {
            if burn < supply && assets < vault {
                let after = crate::guard::read_rate(vault - assets, supply - burn, o).ok();
                prop_assert!(after >= before, "unstake {burn}: {before:?} -> {after:?}");
            }
        }
    }
}
