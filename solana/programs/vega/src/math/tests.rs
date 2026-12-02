//! Property tests for the protocol-wide notional caps (`math::risk`): for any
//! input the checks return `Ok` or a graceful `Err`, never panic, and accept
//! exactly the totals within the cap.

use proptest::prelude::*;

use crate::math::risk;

const USD_MAX: u64 = 1_000_000_000_000_000; // ~$1B (6-dec)

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, ..ProptestConfig::default() })]

    /// check_global_oi_cap with cap==0 ALWAYS passes (unlimited), for any
    /// current OI / added notional including near-max values.
    #[test]
    fn prop_global_oi_cap_zero_unlimited(
        current in 0u64..=u64::MAX,
        added in 0u64..=u64::MAX,
    ) {
        prop_assert!(risk::check_global_oi_cap(current, added, 0).is_ok());
    }

    /// check_global_oi_cap with a real cap: Ok iff current+added <= cap (using
    /// u128 to avoid wrap), never panics.
    #[test]
    fn prop_global_oi_cap_respected(
        current in 0u64..=USD_MAX,
        added in 0u64..=USD_MAX,
        cap in 1u64..=u64::MAX,
    ) {
        let projected = current as u128 + added as u128;
        match risk::check_global_oi_cap(current, added, cap) {
            Ok(()) => prop_assert!(projected <= cap as u128),
            Err(_) => prop_assert!(projected > cap as u128),
        }
    }

    /// check_per_user_cap: cap==0 unlimited; otherwise Ok iff projected <= cap.
    #[test]
    fn prop_per_user_cap(
        existing in 0u64..=USD_MAX,
        added in 0u64..=USD_MAX,
        cap in 0u64..=u64::MAX,
    ) {
        let res = risk::check_per_user_cap(existing, added, cap);
        if cap == 0 {
            prop_assert!(res.is_ok());
        } else {
            let projected = existing as u128 + added as u128;
            match res {
                Ok(()) => prop_assert!(projected <= cap as u128),
                Err(_) => prop_assert!(projected > cap as u128),
            }
        }
    }
}

#[test]
fn seed_global_oi_cap_zero_unlimited_at_max() {
    assert!(risk::check_global_oi_cap(u64::MAX, u64::MAX, 0).is_ok());
}
