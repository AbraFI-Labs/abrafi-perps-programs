//! Margin value of non-USDaf registry collateral, in cash units (USD / 10^12,
//! the `FundingCash` unit). Every result is rounded down, against the trader.
//!
//! Collateral value only ever raises the equity a cross health check compares
//! with its margin requirement. It is never written to cash, so it never
//! enters free USDaf or the solvency floor.
use anchor_lang::prelude::*;

use crate::clearing::BASE_SCALE;
use crate::errors::{CollateralError, CreditLineError, VegaError};
use crate::state::config::{COLLATERAL_RECOGNITION_LINE_CAPPED, COLLATERAL_RECOGNITION_OFF};
use crate::state::{MAX_BPS, MAX_COLLATERAL_DECIMALS};

/// Cash units per micro-dollar: a 6-decimal price times this is cash units.
const CASH_PER_PRICE_UNIT: u128 = 1_000_000;

/// One held token's value after its haircut, and its concentration share.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CollateralValue {
    pub value: u128,
    pub share_bps: u16,
}

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

/// Exact `floor(a × b / d)` without forming `a × b`: fails only when the
/// result itself (or `(a mod d) × b`, below `d × b`) does not fit.
fn mul_div_floor(a: u128, b: u128, d: u128) -> Result<u128> {
    let whole = (a / d).checked_mul(b).ok_or_else(overflow)?;
    let part = (a % d).checked_mul(b).ok_or_else(overflow)? / d;
    whole.checked_add(part).ok_or_else(overflow)
}

/// Value of `amount` raw units of a `decimals`-precision token priced at
/// `price6` (USD × 10^6 per whole token), after `haircut_bps`:
/// `floor(amount × price6 × (10000 − haircut) × 10^6 / (10^decimals × 10^4))`.
/// No price (stale, missing, or an entry that counts nothing) is worth 0.
pub fn token_value(
    amount: u64,
    decimals: u8,
    price6: Option<u64>,
    haircut_bps: u16,
) -> Result<u128> {
    require!(
        decimals <= MAX_COLLATERAL_DECIMALS,
        CollateralError::InvalidMintDecimals
    );
    require!(
        haircut_bps <= MAX_BPS,
        CollateralError::InvalidCollateralParams
    );
    let Some(price6) = price6 else { return Ok(0) };
    // amount < 2^64, price6 ≤ 10^15 (the published bound) and the factor
    // ≤ 10^4 keep the numerator below 2^128 at any price the reader accepts.
    let num = u128::from(amount)
        .checked_mul(u128::from(price6))
        .and_then(|n| n.checked_mul(u128::from(MAX_BPS - haircut_bps)))
        .ok_or_else(overflow)?;
    let den = 10u128.pow(u32::from(decimals)) * u128::from(MAX_BPS);
    mul_div_floor(num, CASH_PER_PRICE_UNIT, den)
}

/// The collateral credit of one trader's cross equity (the borrow limit H,
/// `math::borrow`). Each token counts at most its share of the trader's
/// collateral plus own cash:
/// `counted_i = min(v_i, floor(share_i × D / 10000))`, `D = Σ v_j + own_cash`.
/// A share of 10000 (the default) leaves the token's value unchanged.
///
/// `own_cash` is `math::borrow::own_cash`, cross cash less the line's debt:
/// USDaf drawn on the line is in cash and in debt alike, so borrowing never
/// widens the base it was borrowed against.
///
/// This is the one place collateral turns into margin credit.
pub fn collateral_credit(values: &[CollateralValue], own_cash: u128) -> Result<u128> {
    let mut base = own_cash;
    for v in values {
        base = base.checked_add(v.value).ok_or_else(overflow)?;
    }
    let mut credit = 0u128;
    for v in values {
        require!(
            (1..=MAX_BPS).contains(&v.share_bps),
            CollateralError::InvalidCollateralParams
        );
        let cap = mul_div_floor(base, u128::from(v.share_bps), u128::from(MAX_BPS))?;
        credit = credit.checked_add(v.value.min(cap)).ok_or_else(overflow)?;
    }
    Ok(credit)
}

/// The collateral credit `h` (cash units) a health check counts under the
/// `ProtocolConfig.collateral_recognition` setting: all of it while the
/// setting is off; at most the trader's credit line, drawn principal `p` plus
/// funded reservation `r` (USDaf atoms), while it is on. The line is what
/// funds a loss the collateral backs, so collateral beyond it adds no margin.
///
/// The result is not reduced by `p`: the caller charges the debt separately,
/// so `recognized − p` may be negative (collateral worth less than the drawn
/// principal) and is never floored. A draw moves an amount from `r` to `p`
/// and into cash, so it leaves this value, and equity, unchanged.
pub fn recognized(h: u128, p: u64, r: u64, setting: u8) -> Result<u128> {
    match setting {
        COLLATERAL_RECOGNITION_OFF => Ok(h),
        COLLATERAL_RECOGNITION_LINE_CAPPED => {
            // (p + r) < 2^65 and BASE_SCALE = 10^6, so this cannot overflow.
            let line = u128::from(p)
                .checked_add(u128::from(r))
                .and_then(|l| l.checked_mul(BASE_SCALE as u128))
                .ok_or_else(overflow)?;
            Ok(h.min(line))
        }
        _ => err!(CreditLineError::InvalidCreditLineSettings),
    }
}

#[cfg(test)]
mod tests;
