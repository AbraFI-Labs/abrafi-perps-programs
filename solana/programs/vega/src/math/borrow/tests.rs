use super::*;
use crate::errors::VegaError;
use crate::oracle::MAX_PUBLISHED_PRICE_6DEC;
use proptest::prelude::*;

const S: i128 = BASE_SCALE;

fn code(e: Error) -> u32 {
    match e {
        Error::AnchorError(a) => a.error_code_number,
        Error::ProgramError(p) => panic!("unexpected program error {p:?}"),
    }
}

fn v(value: u128, share_bps: u16) -> CollateralValue {
    CollateralValue { value, share_bps }
}

/// Whole cash units as exact units.
fn exact(cash: i128) -> i128 {
    cash * S
}

fn token(
    amount: u64,
    price6: Option<u64>,
    haircut_bps: u16,
    threshold_bps: u16,
    share_bps: u16,
) -> LoanToken {
    LoanToken {
        amount,
        decimals: 6,
        price6,
        haircut_bps,
        threshold_bps,
        share_bps,
    }
}

#[test]
fn own_cash_floor() {
    // Whole cash units, no debt: the positive cash.
    assert_eq!(own_cash(exact(5), 0), 5);
    // A negative carry floors down; a positive carry below a unit is dropped.
    assert_eq!(own_cash(exact(5) - 1, 0), 4);
    assert_eq!(own_cash(exact(5) + S - 1, 0), 5);
    // Negative cash is 0.
    assert_eq!(own_cash(-1, 0), 0);
    assert_eq!(own_cash(exact(-5), 0), 0);
    // Debt comes off whole.
    assert_eq!(own_cash(exact(70), 50), 20);
    assert_eq!(own_cash(exact(50), 50), 0);
    // cash < debt: 0, no underflow, including at the extremes.
    assert_eq!(own_cash(exact(49), 50), 0);
    assert_eq!(own_cash(exact(1), u128::MAX), 0);
    assert_eq!(own_cash(i128::MIN, u128::MAX), 0);
    assert_eq!(own_cash(i128::MAX, 0), (i128::MAX / S) as u128);
    // Debt one unit above floored cash with a carry: still 0.
    assert_eq!(own_cash(exact(50) + S - 1, 51), 0);
}

/// The design's loop (one token, h = 100, share 50 %): drawn USDaf lands
/// in cash and in debt alike, so it never widens the share base.
#[test]
fn share_cap_ignores_borrowed_cash() {
    let h = [v(100, 5_000)];
    let limit =
        |cash: i128, debt: u128| collateral_credit(&h, own_cash(exact(cash), debt)).unwrap();
    assert_eq!(limit(0, 0), 50, "start");
    assert_eq!(limit(50, 50), 50, "after a draw of 50");
    assert_eq!(limit(75, 75), 50, "after a further draw of 25");
    assert_eq!(
        limit(100, 100),
        50,
        "repeated draws never reach the full value"
    );
    // The trader's own deposit of 20 after a draw of 50 lifts the cap.
    assert_eq!(limit(70, 50), 60, "own deposit 20");
    // Interest raises debt but not cash: H can only fall.
    assert_eq!(limit(70, 55), 57);
}

#[test]
fn deficit_is_debt_above_h() {
    assert_eq!(deficit(0, 0), 0);
    assert_eq!(deficit(49, 50), 0);
    assert_eq!(deficit(50, 50), 0);
    assert_eq!(deficit(51, 50), 1);
    assert_eq!(deficit(u128::MAX, 0), u128::MAX);
    assert_eq!(deficit(0, u128::MAX), 0);
}

#[test]
fn threshold_values_and_bounds() {
    // One whole token at $1, haircut 20 %: h = $0.80, borrow share 8,000.
    let one = 1_000_000;
    let usd = 1_000_000_000_000u128;
    let at = |lt: u16| threshold_value(&token(one, Some(1_000_000), 2_000, lt, 10_000));
    assert_eq!(at(0).unwrap(), 0, "unset counts 0");
    assert_eq!(
        code(at(8_000).unwrap_err()),
        u32::from(CollateralError::ThresholdInvalid),
        "at the borrow share"
    );
    assert_eq!(at(8_001).unwrap(), usd * 8_001 / 10_000, "one bp above");
    assert_eq!(at(10_000).unwrap(), usd, "the whole value");
    assert_eq!(
        code(at(10_001).unwrap_err()),
        u32::from(CollateralError::ThresholdInvalid),
        "above 10,000"
    );
    // A 10,000 haircut counts nothing in L either.
    assert_eq!(
        threshold_value(&token(one, Some(1_000_000), 10_000, 10_000, 10_000)).unwrap(),
        0
    );
    // A zero haircut leaves no valid threshold (it would have to exceed
    // 10,000): only unset is accepted.
    let zero = |lt: u16| threshold_value(&token(one, Some(1_000_000), 0, lt, 10_000));
    assert_eq!(zero(0).unwrap(), 0);
    assert_eq!(
        code(zero(9_999).unwrap_err()),
        u32::from(CollateralError::ThresholdInvalid)
    );
    assert_eq!(
        code(zero(10_000).unwrap_err()),
        u32::from(CollateralError::ThresholdInvalid)
    );
    // A one-bp haircut: 10,000 is the only valid threshold.
    let one_bp = |lt: u16| threshold_value(&token(one, Some(1_000_000), 1, lt, 10_000));
    assert_eq!(
        code(one_bp(9_999).unwrap_err()),
        u32::from(CollateralError::ThresholdInvalid)
    );
    assert_eq!(one_bp(10_000).unwrap(), usd);
    // No usable price counts 0.
    assert_eq!(
        threshold_value(&token(one, None, 2_000, 9_000, 10_000)).unwrap(),
        0
    );
}

#[test]
fn loan_values_disabled_asset() {
    // An entry that counts nothing reaches here with no price (`quote_at`),
    // or with a 10,000 haircut: 0 in both H and L.
    let none = token(1_000_000, None, 2_000, 9_000, 10_000);
    let full_haircut = token(1_000_000, Some(1_000_000), 10_000, 10_000, 10_000);
    assert_eq!(
        loan_values(&[none, full_haircut], 0).unwrap(),
        LoanValues::default()
    );
    // Own cash alone never counts: it only widens the share base.
    assert_eq!(loan_values(&[], 1_000).unwrap(), LoanValues::default());
}

#[test]
fn loan_values_share_bases() {
    let usd = 1_000_000_000_000u128;
    // Two tokens of $100 each, haircut 20 %, threshold 90 %, first capped at 40 %.
    let a = token(100_000_000, Some(1_000_000), 2_000, 9_000, 4_000);
    let b = token(100_000_000, Some(1_000_000), 2_000, 9_000, 10_000);
    let got = loan_values(&[a, b], 0).unwrap();
    // H: base 160 → a capped at 64, b 80. L: base 180 → a capped at 72, b 90.
    assert_eq!(got.h, 144 * usd);
    assert_eq!(got.l, 162 * usd);
    // Own cash of $40 widens both bases: a's cap rises to 80 and 88.
    let got = loan_values(&[a, b], 40 * usd).unwrap();
    assert_eq!(got.h, 160 * usd);
    assert_eq!(got.l, 178 * usd);
}

#[test]
fn loan_value_ignores_borrowed_cash() {
    let a = token(100_000_000, Some(1_000_000), 2_000, 9_000, 5_000);
    let before = loan_values(&[a], own_cash(0, 0)).unwrap();
    // Own cash 0 and 10^9 cash units borrowed (cash and debt alike).
    let after = loan_values(&[a], own_cash(exact(1_000_000_000), 1_000_000_000)).unwrap();
    assert_eq!(before, after);
}

#[test]
fn loan_values_extremes() {
    // Eight tokens at u64::MAX amounts and the highest published price, at
    // six decimals, fit u128 with room.
    let max = token(u64::MAX, Some(MAX_PUBLISHED_PRICE_6DEC), 1, 10_000, 10_000);
    let h_one = token_value(u64::MAX, 6, Some(MAX_PUBLISHED_PRICE_6DEC), 1).unwrap();
    let l_one = token_value(u64::MAX, 6, Some(MAX_PUBLISHED_PRICE_6DEC), 0).unwrap();
    let got = loan_values(&[max; 8], u128::MAX / 4).unwrap();
    assert_eq!(got.h, 8 * h_one);
    assert_eq!(got.l, 8 * l_one);
    // At zero decimals one token's value itself exceeds u128: an explicit
    // `MathOverflow`, never a panic or a wrapped value.
    let huge = LoanToken { decimals: 0, ..max };
    assert_eq!(
        code(loan_values(&[huge], 0).unwrap_err()),
        u32::from(VegaError::MathOverflow)
    );
    // Own cash at the u128 limit overflows the share base: refused.
    assert_eq!(
        code(loan_values(&[max], u128::MAX).unwrap_err()),
        u32::from(VegaError::MathOverflow)
    );
}

fn arb_token() -> impl Strategy<Value = LoanToken> {
    (
        0u64..=1_000_000_000_000_000,
        0u8..=9,
        prop_oneof![Just(None), (1u64..=1_000_000_000_000).prop_map(Some)],
        0u16..10_000,
        1u16..=10_000,
    )
        .prop_flat_map(|(amount, decimals, price6, haircut_bps, share_bps)| {
            // A zero haircut leaves no valid threshold (it must be above
            // 10,000): such a token can only be unset.
            let low = 10_000 - haircut_bps + 1;
            (0u16..=10_000).prop_map(move |t| LoanToken {
                amount,
                decimals,
                price6,
                haircut_bps,
                threshold_bps: if t == 0 || low > 10_000 {
                    0
                } else {
                    t.max(low)
                },
                share_bps,
            })
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]

    /// A draw of `d` atoms adds `d` to cash and to debt: own cash and H
    /// never change. Interest (debt up, cash unchanged) never raises H.
    #[test]
    fn prop_h_never_rises_with_borrowed_cash(
        tokens in prop::collection::vec(arb_token(), 0..=8),
        cash in -(1i128 << 80)..(1i128 << 80),
        debt in 0u128..(1u128 << 80),
        d in 0u64..=u64::MAX,
        interest in 0u128..(1u128 << 70),
    ) {
        let drawn = u128::from(d) * BASE_SCALE as u128;
        let own = own_cash(cash, debt);
        let own_drawn = own_cash(cash + drawn as i128, debt + drawn);
        prop_assert_eq!(own, own_drawn);
        let before = loan_values(&tokens, own).unwrap();
        prop_assert_eq!(before, loan_values(&tokens, own_drawn).unwrap());
        let accrued = loan_values(&tokens, own_cash(cash, debt + interest)).unwrap();
        prop_assert!(accrued.h <= before.h && accrued.l <= before.l);
    }

    /// With every threshold set (strictly above its borrow share), L ≥ H.
    #[test]
    fn prop_l_at_least_h(
        tokens in prop::collection::vec(arb_token().prop_filter("a threshold can be set", |t| t.haircut_bps > 0), 0..=8),
        own in 0u128..(1u128 << 100),
    ) {
        let set: Vec<LoanToken> = tokens
            .into_iter()
            .map(|t| LoanToken { threshold_bps: t.threshold_bps.max(10_000 - t.haircut_bps + 1), ..t })
            .collect();
        let got = loan_values(&set, own).unwrap();
        prop_assert!(got.l >= got.h, "{got:?}");
    }

    /// A higher price of one token never lowers H or L.
    #[test]
    fn prop_values_monotone_in_prices(
        tokens in prop::collection::vec(arb_token(), 1..=8),
        own in 0u128..(1u128 << 100),
        pick in 0usize..8,
        up in 0u64..=1_000_000_000_000,
    ) {
        let i = pick % tokens.len();
        let mut higher = tokens.clone();
        higher[i].price6 = Some(higher[i].price6.unwrap_or(0).saturating_add(up).max(1));
        let lo = loan_values(&tokens, own).unwrap();
        let hi = loan_values(&higher, own).unwrap();
        prop_assert!(hi.h >= lo.h && hi.l >= lo.l, "{lo:?} {hi:?}");
    }
}
