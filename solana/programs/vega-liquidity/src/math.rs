//! Pure interest math: no accounts, no clock reads. Collateral-auction
//! pricing is in `auction_math`.
//!
//! Units: amounts are raw token units (`u64`); utilisation is WAD fixed
//! point (`u128`, `WAD = 1e18`); rates are bps per year (`u32`); the pool's
//! rate accumulator is bps x seconds (`u128`).
//!
//! Interest is simple, ACT/365, on drawn principal only: a record owes
//! `principal * rate_bps * seconds / (10_000 * 365 * 86_400)` for each
//! interval, and never interest on interest. The rate depends on the pool's
//! utilisation, so the pool keeps the running sum of `rate_bps * seconds`
//! (`rate_accumulator`); a record's interest for any span is its principal
//! times the accumulator's growth over that span, divided by
//! `INTEREST_DENOMINATOR`. A rate change therefore applies only from the
//! moment the pool is accrued at the old rate, which every change does first.
//! While the debt pool is paused the rate is 0: no interest runs for paused
//! time, and pausing and unpausing accrue first at the old state.
//!
//! Rounding is always in the pool's favour:
//!
//! | Quantity                      | Direction |
//! |-------------------------------|-----------|
//! | interest owed (debt read)     | up        |
//! | utilisation                   | up        |
//! | rate above the kink           | up        |
//!
//! The reservation fee works the same way on a record's funded, undrawn
//! reservation: simple, ACT/365, at the flat annual `reservation_fee_bps`.
//! The pool keeps `fee_accumulator` (fee bps x seconds), which stands still
//! while the debt pool is paused, and a record owes
//! `reserved * growth / INTEREST_DENOMINATOR`. The fee owed rounds up like
//! interest; nothing the trader is credited rounds up.
//!
//! A record keeps the sub-atom part of its interest as an exact remainder
//! (`interest_for`), so accruing often never charges more than accruing once;
//! only the debt it shows rounds that remainder up to one atom.
//!
//! Every operation is checked and fails with `MathOverflow` instead of
//! wrapping. Products that can exceed `u128` go through a 256-bit
//! intermediate (`mul_div_floor` / `mul_div_ceil`).

use anchor_lang::prelude::*;

use crate::constants::*;
use crate::errors::LiquidityError;
use crate::state::{DebtParams, LineParams};

// ---------------------------------------------------------------- mul_div

/// Full 256-bit product of two `u128`, as (high, low) halves.
fn mul_wide(a: u128, b: u128) -> (u128, u128) {
    const MASK: u128 = u64::MAX as u128;
    let (a_hi, a_lo) = (a >> 64, a & MASK);
    let (b_hi, b_lo) = (b >> 64, b & MASK);
    let lo_lo = a_lo * b_lo;
    let hi_lo = a_hi * b_lo;
    let lo_hi = a_lo * b_hi;
    let hi_hi = a_hi * b_hi;
    // Each partial product is < 2^128; the middle sum fits in 2^128 + 2^65.
    let mid = (lo_lo >> 64) + (hi_lo & MASK) + (lo_hi & MASK);
    let lo = (lo_lo & MASK) | (mid << 64);
    let hi = hi_hi + (hi_lo >> 64) + (lo_hi >> 64) + (mid >> 64);
    (hi, lo)
}

/// (hi:lo) / d as (quotient, remainder). `None` when `d == 0` or the quotient
/// does not fit in `u128` (`hi >= d`).
fn div_wide(hi: u128, lo: u128, d: u128) -> Option<(u128, u128)> {
    if d == 0 || hi >= d {
        return None;
    }
    if hi == 0 {
        return Some((lo / d, lo % d));
    }
    // Shift-subtract long division. `rem < d` holds at the top of each step,
    // so the shifted remainder is below 2^129: `carry` is its 129th bit.
    let mut rem = hi;
    let mut q: u128 = 0;
    for i in (0..128).rev() {
        let carry = rem >> 127;
        rem = (rem << 1) | ((lo >> i) & 1);
        q <<= 1;
        if carry == 1 || rem >= d {
            rem = rem.wrapping_sub(d);
            q |= 1;
        }
    }
    Some((q, rem))
}

/// floor(a * b / d).
pub fn mul_div_floor(a: u128, b: u128, d: u128) -> Result<u128> {
    let (hi, lo) = mul_wide(a, b);
    let (q, _) = div_wide(hi, lo, d).ok_or(LiquidityError::MathOverflow)?;
    Ok(q)
}

/// ceil(a * b / d).
pub fn mul_div_ceil(a: u128, b: u128, d: u128) -> Result<u128> {
    let (hi, lo) = mul_wide(a, b);
    let (q, r) = div_wide(hi, lo, d).ok_or(LiquidityError::MathOverflow)?;
    if r == 0 {
        Ok(q)
    } else {
        Ok(q.checked_add(1).ok_or(LiquidityError::MathOverflow)?)
    }
}

fn to_u64(v: u128) -> Result<u64> {
    u64::try_from(v).map_err(|_| error!(LiquidityError::MathOverflow))
}

// ---------------------------------------------------------------- params

/// Bounds for `DebtParams`. The curve rule follows the original debt-interest
/// curve: base + slope may not exceed `MAX_RATE_BPS`, so the rate at 100%
/// utilisation is the curve's own ceiling and nothing is ever clipped.
pub fn validate_debt_params(p: &DebtParams) -> Result<()> {
    // Interest is required: a 0% base rate is refused (owner decision).
    require!(p.base_rate_bps > 0, LiquidityError::InvalidRateParams);
    // u64 sum: two u32 values cannot overflow it.
    require!(
        p.base_rate_bps as u64 + p.slope_bps as u64 <= MAX_RATE_BPS as u64,
        LiquidityError::InvalidRateParams
    );
    require!(
        (1..BPS_DENOMINATOR as u16).contains(&p.kink_utilisation_bps),
        LiquidityError::InvalidRateParams
    );
    require!(
        p.min_borrow > 0 && p.min_borrow <= MAX_MIN_BORROW,
        LiquidityError::InvalidRateParams
    );
    // No instruction reads the per-record debt cap since the principal-only
    // borrow was removed; the line's cap is `LineParams::max_line_per_record`
    // (`set_line_params`). A non-zero value would look like a cap that is
    // not there, so only 0 is accepted.
    require!(
        p.max_debt_per_record == 0,
        LiquidityError::InvalidRateParams
    );
    Ok(())
}

/// Bounds for `LineParams`, checked against the `min_borrow` in force. The
/// fee is at most 100% a year; a per-record cap, when set, is at least the
/// smallest draw, so a line can always take one.
pub fn validate_line_params(p: &LineParams, min_borrow: u64) -> Result<()> {
    require!(
        p.reservation_fee_bps <= MAX_RESERVATION_FEE_BPS,
        LiquidityError::InvalidLineParams
    );
    require!(
        p.max_line_per_record == 0 || p.max_line_per_record >= min_borrow,
        LiquidityError::InvalidLineParams
    );
    Ok(())
}

/// Rules for changing `LineParams` from `old` to `new`, on top of the bounds.
/// Re-reservation of released capacity is one-way: once on it cannot be
/// switched off. While on, a release is not counted against the limit, so
/// switching it off would count capacity released earlier as used and could
/// leave `consumed + reserved + released > authorized limit` on a record.
pub fn validate_line_params_change(old: &LineParams, new: &LineParams) -> Result<()> {
    require!(
        !(old.re_reserve_released && !new.re_reserve_released),
        LiquidityError::InvalidLineParams
    );
    Ok(())
}

// ---------------------------------------------------------------- rate curve

/// Utilisation in WAD: ceil(lent * WAD / (cash + lent)); 0 for an empty pool.
/// `lent` is the pool's drawn principal. Rounded up, like every interest
/// quantity, so the rate is never understated. At most `WAD`.
pub fn utilisation_wad(cash: u64, total_debt: u64) -> Result<u128> {
    let total = (cash as u128) + (total_debt as u128);
    if total == 0 {
        return Ok(0);
    }
    mul_div_ceil(total_debt as u128, WAD, total)
}

/// Utilisation in bps, rounded down (for events).
pub fn utilisation_bps(util_wad: u128) -> Result<u16> {
    let bps = mul_div_floor(util_wad, BPS_DENOMINATOR as u128, WAD)?;
    u16::try_from(bps).map_err(|_| error!(LiquidityError::MathOverflow))
}

/// Annual rate in bps: `base` up to the kink, then
/// `base + ceil(slope * (U - kink) / (WAD - kink))`. With `U <= WAD` the extra
/// part is at most `slope`, so a validated curve stays within `MAX_RATE_BPS`;
/// a stored curve that does not is refused rather than clipped.
pub fn borrow_rate_bps(util_wad: u128, p: &DebtParams) -> Result<u32> {
    require!(util_wad <= WAD, LiquidityError::MathOverflow);
    require!(
        (1..BPS_DENOMINATOR as u16).contains(&p.kink_utilisation_bps),
        LiquidityError::InvalidRateParams
    );
    let kink = (p.kink_utilisation_bps as u128) * (WAD / BPS_DENOMINATOR as u128);
    let rate = if util_wad <= kink {
        p.base_rate_bps as u128
    } else {
        let extra = mul_div_ceil(p.slope_bps as u128, util_wad - kink, WAD - kink)?;
        (p.base_rate_bps as u128)
            .checked_add(extra)
            .ok_or(LiquidityError::MathOverflow)?
    };
    require!(
        rate <= MAX_RATE_BPS as u128,
        LiquidityError::InvalidRateParams
    );
    Ok(rate as u32)
}

/// Simple interest on `principal` for an accumulator growth of
/// `accumulator_delta` (bps x seconds), plus a carried `remainder` (the
/// numerator part below one atom from earlier accruals, `< INTEREST_DENOMINATOR`).
/// Returns (whole atoms, new remainder):
/// `n = principal * delta + remainder`, `(n / D, n % D)` with
/// `D = INTEREST_DENOMINATOR`. Exact: splitting a span in two gives the same
/// total as one accrual.
pub fn interest_for(principal: u64, accumulator_delta: u128, remainder: u64) -> Result<(u64, u64)> {
    require!(
        (remainder as u128) < INTEREST_DENOMINATOR,
        LiquidityError::MathOverflow
    );
    let n = (principal as u128)
        .checked_mul(accumulator_delta)
        .and_then(|v| v.checked_add(remainder as u128))
        .ok_or(LiquidityError::MathOverflow)?;
    // The remainder is below D (about 3.2e11), so it fits a u64.
    Ok((
        to_u64(n / INTEREST_DENOMINATOR)?,
        (n % INTEREST_DENOMINATOR) as u64,
    ))
}

/// Reservation fee on `reserved` for a fee-accumulator growth of
/// `accumulator_delta` (bps x seconds), plus a carried `remainder`
/// (`< INTEREST_DENOMINATOR`). Same arithmetic as `interest_for`: returns
/// (whole atoms, new remainder), exact under splitting.
pub fn fee_for(reserved: u64, accumulator_delta: u128, remainder: u128) -> Result<(u64, u128)> {
    require!(
        remainder < INTEREST_DENOMINATOR,
        LiquidityError::MathOverflow
    );
    // Below INTEREST_DENOMINATOR (about 3.2e11), so it fits a u64.
    let (whole, rem) = interest_for(reserved, accumulator_delta, remainder as u64)?;
    Ok((whole, rem as u128))
}

/// Reservation fee still owed, rounded up: whole atoms plus one atom for any
/// remainder.
pub fn fee_owed(fee_owed: u64, remainder: u128) -> Result<u64> {
    fee_owed
        .checked_add(u64::from(remainder != 0))
        .ok_or_else(|| error!(LiquidityError::MathOverflow))
}

/// Interest still owed on a record, rounded up: the whole atoms already
/// accrued plus one atom for any remainder.
pub fn interest_owed(accrued_interest: u64, remainder: u64) -> Result<u64> {
    accrued_interest
        .checked_add(u64::from(remainder != 0))
        .ok_or_else(|| error!(LiquidityError::MathOverflow))
}

/// Splits a payment into (interest, principal): interest first.
/// `interest_owed` is the rounded-up interest (`interest_owed`).
pub fn split_repayment(
    pay: u64,
    interest_owed: u64,
    principal_outstanding: u64,
) -> Result<(u64, u64)> {
    let debt = interest_owed
        .checked_add(principal_outstanding)
        .ok_or(LiquidityError::MathOverflow)?;
    require!(pay <= debt, LiquidityError::MathOverflow);
    let interest = pay.min(interest_owed);
    Ok((interest, pay - interest))
}

/// Splits a payment into (fee, interest, principal): reservation fee first,
/// then interest, then principal. `fee_owed` and `interest_owed` are the
/// rounded-up amounts.
pub fn split_line_repayment(
    pay: u64,
    fee_owed: u64,
    interest_owed: u64,
    principal_outstanding: u64,
) -> Result<(u64, u64, u64)> {
    // The rest after the fee is split as before; it exceeds interest plus
    // principal exactly when `pay` exceeds the whole debt.
    let fee = pay.min(fee_owed);
    let (interest, principal) = split_repayment(pay - fee, interest_owed, principal_outstanding)?;
    Ok((fee, interest, principal))
}

/// Result of one pool accrual step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Accrual {
    pub accumulator_before: u128,
    pub accumulator_after: u128,
    /// Rate in force during the interval (utilisation at its start); 0 while
    /// nothing is lent, when no one owes interest, and while the debt pool
    /// is paused.
    pub rate_bps: u32,
    pub utilisation_bps: u16,
    /// Seconds accrued; 0 when the clock did not advance or went backwards.
    pub dt: u64,
    /// New `last_accrual_ts`: `now`, or the old value when the clock went
    /// backwards.
    pub accrued_to: i64,
}

/// One lazy accrual of a pool's rate accumulator. Pure: the caller writes
/// `accumulator_after` and `accrued_to` back.
///
/// The rate for the interval comes from `params` and the pool's cash and
/// drawn principal at the interval's start. So every change to the pool's
/// cash, principal or parameters must accrue first, at the old values; a
/// parameter change then never applies to time already passed.
///
/// A clock that goes backwards changes nothing, not even `last_accrual_ts`:
/// moving it back would charge the same seconds twice once the clock
/// recovers.
///
/// With `paused` (the debt pool paused for the whole interval, see
/// `LiquidityConfig::interest_paused`) the interval's rate is 0: the
/// accumulator stays where it is and only `accrued_to` moves to `now`, so
/// no borrower is charged for paused time (owner decision).
pub fn accrue(
    cash: u64,
    total_principal: u64,
    accumulator: u128,
    last_accrual_ts: i64,
    now: i64,
    params: &DebtParams,
    paused: bool,
) -> Result<Accrual> {
    let (dt, accrued_to) = if now > last_accrual_ts {
        // now > last, so the difference is positive and below 2^64.
        ((now as i128 - last_accrual_ts as i128) as u64, now)
    } else {
        (0, last_accrual_ts)
    };
    let util = utilisation_wad(cash, total_principal)?;
    // Nothing lent: no one owes interest, and the curve need not be set yet.
    let rate_bps = if total_principal == 0 || paused {
        0
    } else {
        borrow_rate_bps(util, params)?
    };
    let accumulator_after = (rate_bps as u128)
        .checked_mul(dt as u128)
        .and_then(|v| v.checked_add(accumulator))
        .ok_or(LiquidityError::MathOverflow)?;
    Ok(Accrual {
        accumulator_before: accumulator,
        accumulator_after,
        rate_bps,
        utilisation_bps: utilisation_bps(util)?,
        dt,
        accrued_to,
    })
}

/// Result of one reservation-fee accrual step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeeAccrual {
    pub accumulator_before: u128,
    pub accumulator_after: u128,
    /// Fee rate in force during the interval; 0 while the debt pool is paused.
    pub rate_bps: u16,
    /// Seconds accrued; 0 when the clock did not advance or went backwards.
    pub dt: u64,
    /// New `fee_last_ts`: `now`, or the old value when the clock went
    /// backwards.
    pub accrued_to: i64,
}

/// One lazy accrual of the pool's reservation-fee accumulator at the flat
/// annual `fee_bps`. Pure; same clock rules as `accrue`: a backwards clock
/// changes nothing, and while `paused` the accumulator stays and only
/// `accrued_to` moves, so no reservation is charged for paused time. A fee
/// change must accrue first at the old rate.
pub fn accrue_fee(
    accumulator: u128,
    last_ts: i64,
    now: i64,
    fee_bps: u16,
    paused: bool,
) -> Result<FeeAccrual> {
    let (dt, accrued_to) = if now > last_ts {
        // now > last, so the difference is positive and below 2^64.
        ((now as i128 - last_ts as i128) as u64, now)
    } else {
        (0, last_ts)
    };
    let rate_bps = if paused { 0 } else { fee_bps };
    let accumulator_after = (rate_bps as u128)
        .checked_mul(dt as u128)
        .and_then(|v| v.checked_add(accumulator))
        .ok_or(LiquidityError::MathOverflow)?;
    Ok(FeeAccrual {
        accumulator_before: accumulator,
        accumulator_after,
        rate_bps,
        dt,
        accrued_to,
    })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod proptests;
