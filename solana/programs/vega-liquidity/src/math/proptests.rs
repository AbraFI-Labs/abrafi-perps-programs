//! Property tests over the configured bounds (proptest, dev-only, as in Vega).

use super::*;
use proptest::prelude::*;

fn add_wide((hi, lo): (u128, u128), x: u128) -> (u128, u128) {
    let (lo, carry) = lo.overflowing_add(x);
    (hi + carry as u128, lo)
}

fn params_strategy() -> impl Strategy<Value = DebtParams> {
    (1u32..=MAX_RATE_BPS, 1u16..=9_999u16).prop_flat_map(|(base, kink)| {
        (0u32..=MAX_RATE_BPS - base).prop_map(move |slope| DebtParams {
            base_rate_bps: base,
            slope_bps: slope,
            kink_utilisation_bps: kink,
            min_borrow: 1,
            max_debt_per_record: 0,
        })
    })
}

proptest! {
    #[test]
    fn mul_div_is_exact_long_division(a in any::<u128>(), b in any::<u128>(), d in 1u128..) {
        let product = mul_wide(a, b);
        match div_wide(product.0, product.1, d) {
            Some((q, r)) => {
                prop_assert!(r < d);
                // q * d + r == a * b, in 256 bits.
                prop_assert_eq!(add_wide(mul_wide(q, d), r), product);
                prop_assert_eq!(mul_div_floor(a, b, d).unwrap(), q);
                prop_assert_eq!(mul_div_ceil(a, b, d).ok(), if r == 0 { Some(q) } else { q.checked_add(1) });
            }
            None => prop_assert!(product.0 >= d),
        }
        if let Some(p) = a.checked_mul(b) {
            prop_assert_eq!(mul_div_floor(a, b, d).unwrap(), p / d);
        }
    }

    /// Interest is exact and simple: accruing a span in two steps (carrying
    /// the remainder) gives the same atoms and remainder as one step, and the
    /// whole atoms are floor(principal * rate * dt / (10_000 * year)).
    #[test]
    fn interest_is_exact_and_splits_without_drift(
        principal in 0u64..=u64::MAX / 101,
        rate in 0u32..=MAX_RATE_BPS,
        dt in 0u64..=MAX_ACCRUAL_SECONDS,
        cut in 0u64..=MAX_ACCRUAL_SECONDS,
    ) {
        let cut = cut.min(dt);
        let d = rate as u128 * dt as u128;
        let (whole, rem) = interest_for(principal, d, 0).unwrap();
        prop_assert_eq!(whole as u128, principal as u128 * d / INTEREST_DENOMINATOR);
        prop_assert_eq!(rem as u128, principal as u128 * d % INTEREST_DENOMINATOR);
        let (w1, r1) = interest_for(principal, rate as u128 * cut as u128, 0).unwrap();
        let (w2, r2) = interest_for(principal, rate as u128 * (dt - cut) as u128, r1).unwrap();
        prop_assert_eq!((w1 + w2, r2), (whole, rem));
        // Owed interest rounds up by at most one atom.
        let owed = interest_owed(whole, rem).unwrap();
        prop_assert!(owed == whole || (owed == whole + 1 && rem > 0));
    }

    /// Interest first, and a payment is split exactly.
    #[test]
    fn repayment_split_is_interest_first(pay in any::<u64>(), interest in 0u64..=u64::MAX / 2, principal in 0u64..=u64::MAX / 2) {
        match split_repayment(pay, interest, principal) {
            Ok((i, p)) => {
                prop_assert_eq!(i + p, pay);
                prop_assert!(p == 0 || i == interest);
                prop_assert!(p <= principal);
            }
            Err(_) => prop_assert!(pay > interest + principal),
        }
    }

    #[test]
    fn rate_is_monotonic_and_bounded(p in params_strategy(), u1 in 0u128..=WAD, u2 in 0u128..=WAD) {
        let (lo, hi) = if u1 <= u2 { (u1, u2) } else { (u2, u1) };
        let r_lo = borrow_rate_bps(lo, &p).unwrap();
        let r_hi = borrow_rate_bps(hi, &p).unwrap();
        validate_debt_params(&p).unwrap();
        prop_assert!(r_lo <= r_hi);
        prop_assert!(r_hi <= p.base_rate_bps + p.slope_bps);
        prop_assert!(r_hi <= MAX_RATE_BPS);
        prop_assert!(r_lo >= p.base_rate_bps);
    }
}
