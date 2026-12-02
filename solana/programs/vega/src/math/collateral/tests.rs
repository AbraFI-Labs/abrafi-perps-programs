use super::*;
use crate::oracle::MAX_PUBLISHED_PRICE_6DEC;

const PRICE: u64 = 50_000 * 1_000_000;

fn code(e: Error) -> u32 {
    match e {
        Error::AnchorError(a) => a.error_code_number,
        Error::ProgramError(p) => panic!("unexpected program error {p:?}"),
    }
}

/// Reference floor for inputs whose full product fits in u128.
fn reference(amount: u64, decimals: u8, price6: u64, haircut: u16) -> u128 {
    let num = u128::from(amount) * u128::from(price6) * u128::from(10_000 - haircut) * 1_000_000;
    num / (10u128.pow(u32::from(decimals)) * 10_000)
}

fn v(value: u128, share_bps: u16) -> CollateralValue {
    CollateralValue { value, share_bps }
}

#[test]
fn zero_amount_and_no_price_are_worth_nothing() {
    assert_eq!(token_value(0, 6, Some(PRICE), 0).unwrap(), 0);
    assert_eq!(token_value(1_000_000, 6, None, 0).unwrap(), 0);
    assert_eq!(token_value(u64::MAX, 0, None, 0).unwrap(), 0);
}

#[test]
fn one_atom() {
    // One atom of a 6-decimal token at one micro-dollar is 10^-12 USD: one cash unit.
    assert_eq!(token_value(1, 6, Some(1), 0).unwrap(), 1);
    // At 9 decimals the same atom is worth 10^-15 USD: rounded down to 0.
    assert_eq!(token_value(1, 9, Some(1), 0).unwrap(), 0);
    // One atom of a 9-decimal token at $50,000 is 5 × 10^-5 USD = 5 × 10^7 cash units.
    assert_eq!(token_value(1, 9, Some(PRICE), 0).unwrap(), 50_000_000);
}

#[test]
fn every_precision_values_one_whole_token_the_same() {
    // One whole token at $50,000 with a 20% haircut: $40,000 = 4 × 10^16 cash units.
    for decimals in 0..=9u8 {
        let one = 10u64.pow(u32::from(decimals));
        assert_eq!(
            token_value(one, decimals, Some(PRICE), 2_000).unwrap(),
            40_000 * 1_000_000_000_000,
            "decimals {decimals}"
        );
    }
    assert_eq!(
        code(token_value(1, 10, Some(PRICE), 0).unwrap_err()),
        u32::from(CollateralError::InvalidMintDecimals)
    );
}

#[test]
fn haircut_bounds() {
    let full = token_value(1_000_000, 6, Some(PRICE), 0).unwrap();
    assert_eq!(full, 50_000 * 1_000_000_000_000);
    assert_eq!(
        token_value(1_000_000, 6, Some(PRICE), 9_999).unwrap(),
        full / 10_000
    );
    assert_eq!(token_value(1_000_000, 6, Some(PRICE), 10_000).unwrap(), 0);
    assert_eq!(
        code(token_value(1, 6, Some(PRICE), 10_001).unwrap_err()),
        u32::from(CollateralError::InvalidCollateralParams)
    );
}

#[test]
fn price_at_the_published_bound() {
    // Largest raw amount at the largest accepted price: exactly amount × 10^12 at 9 decimals.
    assert_eq!(
        token_value(u64::MAX, 9, Some(MAX_PUBLISHED_PRICE_6DEC), 0).unwrap(),
        u128::from(u64::MAX) * 1_000_000_000_000
    );
    assert_eq!(
        token_value(u64::MAX, 6, Some(MAX_PUBLISHED_PRICE_6DEC), 0).unwrap(),
        u128::from(u64::MAX) * 1_000_000_000_000_000
    );
    // A value beyond u128 (2^64 whole tokens at $10^9) is refused, never wrapped.
    assert_eq!(
        code(token_value(u64::MAX, 0, Some(MAX_PUBLISHED_PRICE_6DEC), 0).unwrap_err()),
        u32::from(VegaError::MathOverflow)
    );
}

#[test]
fn rounding_is_an_exact_floor() {
    // 3 atoms × 1 × 6667 × 10^6 / 10^10 = 2.0001: floored to 2.
    assert_eq!(token_value(3, 6, Some(1), 3_333).unwrap(), 2);
    for decimals in [0u8, 1, 6, 8, 9] {
        for amount in [1u64, 7, 999_999, 1_000_001, 123_456_789] {
            for price in [1u64, 3, 999_999, 1_000_001, 77_777_777] {
                for haircut in [0u16, 1, 2_000, 3_333, 9_999] {
                    assert_eq!(
                        token_value(amount, decimals, Some(price), haircut).unwrap(),
                        reference(amount, decimals, price, haircut),
                        "{amount} {decimals} {price} {haircut}"
                    );
                }
            }
        }
    }
    // Just below and at a whole cash unit.
    assert_eq!(token_value(9_999, 9, Some(100), 0).unwrap(), 999);
    assert_eq!(token_value(10_000, 9, Some(100), 0).unwrap(), 1_000);
}

#[test]
fn full_share_counts_every_value() {
    assert_eq!(collateral_credit(&[], 0).unwrap(), 0);
    assert_eq!(collateral_credit(&[], 1_000).unwrap(), 0);
    assert_eq!(
        collateral_credit(&[v(100, 10_000), v(7, 10_000)], 0).unwrap(),
        107
    );
    assert_eq!(
        collateral_credit(&[v(u128::MAX / 2, 10_000)], 0).unwrap(),
        u128::MAX / 2
    );
}

#[test]
fn concentration_at_below_and_above_the_cap() {
    // Two tokens, cash 0, first capped at 50%.
    assert_eq!(
        collateral_credit(&[v(50, 5_000), v(50, 10_000)], 0).unwrap(),
        100,
        "at the cap"
    );
    assert_eq!(
        collateral_credit(&[v(49, 5_000), v(50, 10_000)], 0).unwrap(),
        99,
        "below the cap"
    );
    assert_eq!(
        collateral_credit(&[v(51, 5_000), v(49, 10_000)], 0).unwrap(),
        99,
        "one unit above: counted 50"
    );
    // Positive cross cash widens the base.
    assert_eq!(collateral_credit(&[v(100, 5_000)], 100).unwrap(), 100);
    assert_eq!(collateral_credit(&[v(101, 5_000)], 100).unwrap(), 100);
    // A lone token capped at 50% of itself counts half, rounded down.
    assert_eq!(collateral_credit(&[v(3, 5_000)], 0).unwrap(), 1);
    assert_eq!(collateral_credit(&[v(3, 1)], 0).unwrap(), 0);
    assert_eq!(collateral_credit(&[v(10_000, 1)], 0).unwrap(), 1);
}

#[test]
fn concentration_share_bounds_and_overflow() {
    assert_eq!(
        code(collateral_credit(&[v(1, 0)], 0).unwrap_err()),
        u32::from(CollateralError::InvalidCollateralParams)
    );
    assert_eq!(
        code(collateral_credit(&[v(1, 10_001)], 0).unwrap_err()),
        u32::from(CollateralError::InvalidCollateralParams)
    );
    assert_eq!(
        code(collateral_credit(&[v(u128::MAX, 10_000)], 1).unwrap_err()),
        u32::from(VegaError::MathOverflow)
    );
    // The cap of a near-maximal base is computed without overflow.
    assert_eq!(
        collateral_credit(&[v(u128::MAX - 1, 5_000)], 1).unwrap(),
        u128::MAX / 2
    );
}

/// Atoms as cash units.
fn cash(atoms: u64) -> u128 {
    u128::from(atoms) * BASE_SCALE as u128
}

#[test]
fn recognition_off_counts_the_whole_credit() {
    for (h, p, r) in [
        (0, 0, 0),
        (cash(800), 0, 0),
        (cash(800), 400, 400),
        (u128::MAX, u64::MAX, u64::MAX),
    ] {
        assert_eq!(recognized(h, p, r, COLLATERAL_RECOGNITION_OFF).unwrap(), h);
    }
}

#[test]
fn recognition_on_caps_the_credit_at_the_line() {
    let on = COLLATERAL_RECOGNITION_LINE_CAPPED;
    // The worked example: H 800, then P 400 + R 400, then a release to R 300.
    assert_eq!(recognized(cash(800), 0, 800, on).unwrap(), cash(800));
    assert_eq!(recognized(cash(800), 400, 400, on).unwrap(), cash(800));
    assert_eq!(recognized(cash(800), 400, 300, on).unwrap(), cash(700));
    // A line larger than the collateral counts the collateral only.
    assert_eq!(recognized(cash(3_000), 900, 0, on).unwrap(), cash(900));
    assert_eq!(recognized(cash(500), 900, 100, on).unwrap(), cash(500));
    // No line, or no collateral, counts nothing.
    assert_eq!(recognized(cash(800), 0, 0, on).unwrap(), 0);
    assert_eq!(recognized(0, 400, 400, on).unwrap(), 0);
    assert_eq!(recognized(0, 0, 0, on).unwrap(), 0);
}

#[test]
fn recognized_less_principal_is_not_floored() {
    let on = COLLATERAL_RECOGNITION_LINE_CAPPED;
    // Collateral fell below the drawn principal: H 300, P 900. The health
    // check charges P as debt, so the collateral's net contribution is −600.
    let recog = recognized(cash(300), 900, 0, on).unwrap();
    assert_eq!(recog, cash(300));
    assert_eq!(recog as i128 - cash(900) as i128, -(cash(600) as i128));
}

#[test]
fn a_draw_leaves_recognized_collateral_unchanged() {
    let on = COLLATERAL_RECOGNITION_LINE_CAPPED;
    for h in [0, cash(100), cash(500), cash(10_000)] {
        for d in [0, 1, 250, 500] {
            assert_eq!(
                recognized(h, 100 + d, 500 - d, on).unwrap(),
                recognized(h, 100, 500, on).unwrap(),
                "h {h}, draw {d}"
            );
        }
    }
}

#[test]
fn recognition_bounds() {
    let on = COLLATERAL_RECOGNITION_LINE_CAPPED;
    // The largest line fits: (2^64 − 1) × 2 × 10^6 < 2^128.
    let max_line = (u128::from(u64::MAX) * 2) * BASE_SCALE as u128;
    assert_eq!(
        recognized(u128::MAX, u64::MAX, u64::MAX, on).unwrap(),
        max_line
    );
    assert_eq!(
        recognized(max_line - 1, u64::MAX, u64::MAX, on).unwrap(),
        max_line - 1
    );
    for setting in [2, 3, u8::MAX] {
        assert_eq!(
            code(recognized(1, 1, 1, setting).unwrap_err()),
            u32::from(CreditLineError::InvalidCreditLineSettings)
        );
    }
}
