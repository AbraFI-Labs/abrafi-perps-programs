//! Borrow limit and loan-health values of a trader's collateral, in cash
//! units (USD / 10^12, the `FundingCash` unit). Every value is rounded down
//! (against the trader); debt comes in already rounded up.
//!
//! - own cash: `max(0, cash − debt)`, floored. The trader's cross cash that
//!   is not borrowed. It is the only cash in a concentration-share base, so
//!   USDaf drawn on the credit line (which lands in cash and in debt alike)
//!   can never raise the share cap and so the limit it was drawn against.
//! - H, the borrow limit: `Σ min(h_i, share_i × (Σ h_j + own) / 10,000)`
//!   with `h_i` a token's value after its haircut.
//! - L, the liquidation value: the same sum over `l_i`, a token's value at
//!   its liquidation threshold (`l_i = v_i × lt_i / 10,000`).
//! - deficit: `max(0, debt − H)`.
//!
//! A token whose entry counts nothing (Disabled, a 10,000 haircut, no
//! usable price) counts 0 in both H and L; a token with no threshold set
//! (0) counts 0 in L.
#[cfg(test)]
use anchor_lang::prelude::*;

use crate::clearing::BASE_SCALE;
#[cfg(test)]
use crate::errors::CollateralError;
#[cfg(test)]
use crate::math::collateral::{collateral_credit, token_value, CollateralValue};
#[cfg(test)]
use crate::state::MAX_BPS;

/// The trader's own cash: cross cash `cash_exact` (exact units, cash units
/// × `BASE_SCALE` plus the carry) less everything the line owes `debt`
/// (cash units, rounded up), floored to whole cash units and 0 when
/// negative. Without a line read (`debt` 0) it is the positive cash.
pub fn own_cash(cash_exact: i128, debt: u128) -> u128 {
    // floor(cash − debt) = floor(cash) − debt because debt is whole cash
    // units; negative cash has no own part.
    u128::try_from(cash_exact.div_euclid(BASE_SCALE)).map_or(0, |cash| cash.saturating_sub(debt))
}

/// One held token's inputs to H and L: the amount held, its precision, its
/// usable price (`None` counts 0), its haircut, its liquidation threshold
/// (0 = unset) and its concentration share.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoanToken {
    pub amount: u64,
    pub decimals: u8,
    pub price6: Option<u64>,
    pub haircut_bps: u16,
    pub threshold_bps: u16,
    pub share_bps: u16,
}

/// H and L of one trader's collateral.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LoanValues {
    /// Borrow limit H.
    pub h: u128,
    /// Liquidation value L.
    pub l: u128,
}

/// `token`'s threshold value `l_i`: its value at `threshold_bps`, floored,
/// with one rounding as the haircut value has. 0 while the threshold is
/// unset or the haircut is 10,000 (the entry counts nothing). A set
/// threshold must be strictly above the token's borrow share
/// `10,000 − haircut` and at most 10,000 (`ThresholdInvalid`), so `l_i ≥ h_i`.
#[cfg(test)]
pub fn threshold_value(token: &LoanToken) -> Result<u128> {
    if token.threshold_bps == 0 || token.haircut_bps >= MAX_BPS {
        return Ok(0);
    }
    require!(
        token.threshold_bps <= MAX_BPS && token.threshold_bps > MAX_BPS - token.haircut_bps,
        CollateralError::ThresholdInvalid
    );
    // `token_value` charges `(10,000 − haircut)`; a haircut of
    // `10,000 − lt` therefore values the token at `lt`.
    token_value(
        token.amount,
        token.decimals,
        token.price6,
        MAX_BPS - token.threshold_bps,
    )
}

/// H and L of `tokens` with own cash `own`. Each sum uses its own share
/// base: `Σ h_j + own` for H and `Σ l_j + own` for L.
#[cfg(test)]
pub fn loan_values(tokens: &[LoanToken], own: u128) -> Result<LoanValues> {
    let mut h_values = Vec::with_capacity(tokens.len());
    let mut l_values = Vec::with_capacity(tokens.len());
    for t in tokens {
        h_values.push(CollateralValue {
            value: token_value(t.amount, t.decimals, t.price6, t.haircut_bps)?,
            share_bps: t.share_bps,
        });
        l_values.push(CollateralValue {
            value: threshold_value(t)?,
            share_bps: t.share_bps,
        });
    }
    // The same share-capped sum for both, each over its own values.
    Ok(LoanValues {
        h: collateral_credit(&h_values, own)?,
        l: collateral_credit(&l_values, own)?,
    })
}

/// The deficit: what the line owes above the borrow limit, `max(0, debt − H)`.
pub fn deficit(debt: u128, h: u128) -> u128 {
    debt.saturating_sub(h)
}

#[cfg(test)]
mod tests;
