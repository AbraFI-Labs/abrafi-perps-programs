// Included in clearing_core: checked proportional release shared with the funding isolated path.
/// Exact floor(cash * closed / old), for nonnegative cash and 0 <= closed <= old.
/// The quotient is bounded by cash even when the product does not fit i128.
#[inline(never)]
pub(crate) fn proportional_release(cash: i128, closed: i128, old: i128) -> Result<i128> {
    require!(
        cash >= 0 && closed >= 0 && old > 0 && closed <= old,
        VegaError::MathOverflow
    );
    if let Some(product) = cash.checked_mul(closed) {
        return Ok(product / old);
    }
    let (a, b, d) = (cash as u128, closed as u128, old as u128);
    let (mut quotient, mut remainder) = (0u128, 0u128);
    // Binary long division of a*b without forming the product. For each prefix
    // of a, prefix*b = quotient*d + remainder, with remainder < d. Reduce after
    // doubling BEFORE adding b: each temporary is <= 2*d-1 <= u128::MAX.
    // quotient <= prefix <= a <= i128::MAX throughout; there are exactly 127 bits.
    for bit in (0..127).rev() {
        quotient *= 2;
        remainder *= 2;
        if remainder >= d {
            remainder -= d;
            quotient += 1;
        }
        if (a >> bit) & 1 != 0 {
            remainder += b;
            if remainder >= d {
                remainder -= d;
                quotient += 1;
            }
        }
    }
    checked(i128::try_from(quotient).ok())
}

#[cfg(test)]
mod proportional_release_tests {
    use super::proportional_release;

    // Edge vectors: zero and full release, i128::MAX operands whose product overflows i128 (the
    // long-division path), floor rounding (7 * 2 / 3 = 4), and every refused precondition.
    #[test]
    fn zero_full_max_and_invalid_boundaries() {
        let m = i128::MAX;
        for (a, b, d, expected) in [
            (0, m, m, 0),
            (m, 0, m, 0),
            (m, m, m, m),
            (m, 1, 1, m),
            (m, 1, m, 1),
            (1, 1, m, 0),
            (7, 2, 3, 4),
        ] {
            assert_eq!(proportional_release(a, b, d).unwrap(), expected);
        }
        for (a, b, d) in [(-1, 1, 2), (1, -1, 2), (1, 0, 0), (1, 2, 1), (1, 0, -1)] {
            assert!(proportional_release(a, b, d).is_err());
        }
    }

    #[test]
    fn independent_big_integer_reference_vectors() {
        // Python arbitrary-precision reference: expected = a*b//d, not the
        // production recurrence. Includes nonzero remainders and >128-bit products.
        let m = i128::MAX;
        for (a, b, d, expected) in [
            (m, m - 1, m, m - 1),
            (m, m / 2, m - 2, 85070591730234615865843651857942052864),
            (
                m - 123,
                85070591730234615865843651857942052881,
                m - 9,
                85070591730234615865843651857942052823,
            ),
            (
                999000005000000000000000,
                500000000000000,
                1000000000000000,
                499500002500000000000000,
            ),
            (m, 2, 3, 113427455640312821154458202477256070484),
            (m - 1, m - 2, m, m - 3),
        ] {
            assert!(a.checked_mul(b).is_none());
            assert_eq!(proportional_release(a, b, d).unwrap(), expected);
        }
    }

    #[test]
    fn exhaustive_small_remainders_match_direct_integer_reference() {
        for d in 1..=64i128 {
            for b in 0..=d {
                for a in 0..=64i128 {
                    assert_eq!(proportional_release(a, b, d).unwrap(), a * b / d);
                }
            }
        }
    }
}
