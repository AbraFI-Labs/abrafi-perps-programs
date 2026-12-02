//! Pure collateral-auction price and quantity math: no accounts, no clock
//! reads, so Vega, this program and the SDK can share one definition.
//!
//! Units: prices are USD per whole token with 6 decimals; USDaf atoms have 6
//! decimals; collateral amounts are raw token units with at most
//! `MAX_COLLATERAL_DECIMALS` decimals.
//!
//! The discount ramps linearly from 0 to `max_discount_bps` over `ramp_secs`
//! and is clamped at the collateral haircut, so a sale never gives away more
//! than the haircut already withheld from the trader's health.
//!
//! Rounding directions:
//!
//! | Quantity                  | Direction | Why                                          |
//! |---------------------------|-----------|----------------------------------------------|
//! | discount                  | down      | trader's favour: a smaller discount          |
//! | unit price                | up        | trader's favour: a higher price              |
//! | payment for a quantity    | up        | the buyer pays the atom                      |
//! | quantity for a target     | up        | at least the target is raised                |
//!
//! Overshoot of the last unit beyond the target is surplus to the trader, not
//! forfeited. All products use `u128`; a result that does not fit `u64` is a
//! `MathOverflow` error.

use anchor_lang::prelude::*;

use crate::constants::{BPS_DENOMINATOR, MAX_COLLATERAL_DECIMALS};
use crate::errors::LiquidityError;

const BPS: u128 = BPS_DENOMINATOR as u128;

/// A priced lot: the discount in force, the discounted unit price, the
/// quantity offered and what a buyer pays for all of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LotQuote {
    pub discount_bps: u16,
    pub unit_price_6dec: u64,
    pub quantity: u64,
    pub cost: u64,
}

fn scale(collateral_decimals: u8) -> Result<u128> {
    require!(
        collateral_decimals <= MAX_COLLATERAL_DECIMALS,
        LiquidityError::MathOverflow
    );
    Ok(10u128.pow(collateral_decimals as u32))
}

fn to_u64(v: u128) -> Result<u64> {
    u64::try_from(v).map_err(|_| error!(LiquidityError::MathOverflow))
}

/// When a sale's discount curve starts: the latest of its opening, the last
/// time this program's auctions became purchasable again
/// (`auctions_resumed_ts`) and the end of Vega's last global pause
/// (`vega_unpaused_ts`). A pause blocks every buyer, so the curve restarts
/// at a 0 discount once it ends instead of carrying on from where it was:
/// time nobody could buy never deepens the discount.
///
/// `vega_unpaused_ts` is clamped to `now` first, so a value from the future
/// can only make the discount smaller, never larger. The result is never
/// below `opened_ts`, so a pause lifted before the opening changes nothing,
/// and a later start only ever lowers the discount (`discount_bps` is
/// monotone in the elapsed time).
pub fn curve_start(
    opened_ts: i64,
    auctions_resumed_ts: i64,
    vega_unpaused_ts: i64,
    now: i64,
) -> i64 {
    opened_ts
        .max(auctions_resumed_ts)
        .max(vega_unpaused_ts.min(now))
}

/// Discount in force `now`, in bps. Time before `opened_ts` counts as no
/// time elapsed. A zero `ramp_secs` returns the (clamped) maximum rather than
/// dividing by zero; the setter's bounds are the real guard.
pub fn discount_bps(
    opened_ts: i64,
    now: i64,
    max_discount_bps: u16,
    ramp_secs: u32,
    haircut_bps: u16,
) -> u16 {
    let elapsed = now.saturating_sub(opened_ts).max(0) as u64;
    let raw = if elapsed >= ramp_secs as u64 {
        max_discount_bps as u64
    } else {
        // elapsed < ramp_secs <= u32::MAX and max <= u16::MAX: fits u64.
        max_discount_bps as u64 * elapsed / ramp_secs as u64
    };
    raw.min(haircut_bps as u64) as u16
}

/// `oracle_price * (10_000 - discount_bps) / 10_000`, rounded up.
pub fn unit_price_6dec(oracle_price_6dec: u64, discount_bps: u16) -> Result<u64> {
    require!(discount_bps as u128 <= BPS, LiquidityError::MathOverflow);
    let num = (oracle_price_6dec as u128) * (BPS - discount_bps as u128);
    to_u64(num.div_ceil(BPS))
}

/// USDaf atoms a buyer pays for `quantity`: `ceil(quantity * price / 10^dec)`.
pub fn cost_atoms(quantity: u64, unit_price_6dec: u64, collateral_decimals: u8) -> Result<u64> {
    let scale = scale(collateral_decimals)?;
    // A free sale of real collateral is never valid: fail closed.
    require!(
        quantity == 0 || unit_price_6dec > 0,
        LiquidityError::MathOverflow
    );
    let num = (quantity as u128) * (unit_price_6dec as u128);
    to_u64(num.div_ceil(scale))
}

/// Smallest quantity whose cost reaches `target_atoms`, capped at
/// `available` (all of it when even that falls short). A zero target or zero
/// `available` yields 0 (nothing to raise needs nothing), so callers must
/// refuse a zero target or quantity themselves. A zero price is refused: it
/// would make every quantity free.
///
/// Computed directly: `cost(q) >= t` holds exactly when
/// `q * price > (t - 1) * 10^dec`, so the answer is
/// `floor((t - 1) * 10^dec / price) + 1`.
pub fn need_quantity(
    target_atoms: u64,
    available: u64,
    unit_price_6dec: u64,
    collateral_decimals: u8,
) -> Result<u64> {
    let scale = scale(collateral_decimals)?;
    if target_atoms == 0 {
        return Ok(0);
    }
    require!(unit_price_6dec > 0, LiquidityError::MathOverflow);
    let q = ((target_atoms as u128 - 1) * scale) / unit_price_6dec as u128 + 1;
    Ok(q.min(available as u128) as u64)
}

/// Prices a lot at `now`. With a target the quantity is what raises it
/// (capped at `available`); without one it is all of `available`.
#[allow(clippy::too_many_arguments)]
pub fn quote_lot(
    oracle_price_6dec: u64,
    opened_ts: i64,
    now: i64,
    max_discount_bps: u16,
    ramp_secs: u32,
    haircut_bps: u16,
    available: u64,
    target_atoms: Option<u64>,
    collateral_decimals: u8,
) -> Result<LotQuote> {
    let discount_bps = discount_bps(opened_ts, now, max_discount_bps, ramp_secs, haircut_bps);
    let unit_price_6dec = unit_price_6dec(oracle_price_6dec, discount_bps)?;
    let quantity = match target_atoms {
        Some(t) => need_quantity(t, available, unit_price_6dec, collateral_decimals)?,
        None => available,
    };
    let cost = cost_atoms(quantity, unit_price_6dec, collateral_decimals)?;
    Ok(LotQuote {
        discount_bps,
        unit_price_6dec,
        quantity,
        cost,
    })
}

#[cfg(test)]
mod tests;
