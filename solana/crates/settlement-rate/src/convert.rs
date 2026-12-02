//! USD ↔ sUSDaf conversions at a rate (USDaf per share × 10^9), and the
//! staking program's own stake and unstake quotes.
//!
//! USD and share amounts share one scale (6-decimal atoms, or the same
//! numerator at any finer scale), so the functions take `u128` and work for
//! both. The caller picks the rounding by the rule "against the user, for
//! the pool": what a user pays or owes rounds up in shares, what a user
//! receives rounds down. Every function returns `None` on a zero rate or a
//! result that overflows; it never panics.
use crate::RATE_SCALE;

/// `ceil(usd × 10^9 / rate)`: shares a user pays for a USD amount.
pub fn usd_to_shares_ceil(usd: u128, rate: u64) -> Option<u128> {
    if rate == 0 {
        return None;
    }
    usd.checked_mul(u128::from(RATE_SCALE))?
        .checked_add(u128::from(rate) - 1)
        .map(|n| n / u128::from(rate))
}

/// `floor(usd × 10^9 / rate)`: shares a user receives for a USD amount.
pub fn usd_to_shares_floor(usd: u128, rate: u64) -> Option<u128> {
    if rate == 0 {
        return None;
    }
    Some(usd.checked_mul(u128::from(RATE_SCALE))? / u128::from(rate))
}

/// `floor(shares × rate / 10^9)`: the USD value of a share balance (health,
/// a debt cleared by shares paid).
pub fn shares_to_usd_floor(shares: u128, rate: u64) -> Option<u128> {
    if rate == 0 {
        return None;
    }
    Some(shares.checked_mul(u128::from(rate))? / u128::from(RATE_SCALE))
}

/// `ceil(shares × rate / 10^9)`: the USD a user owes for shares drawn.
pub fn shares_to_usd_ceil(shares: u128, rate: u64) -> Option<u128> {
    if rate == 0 {
        return None;
    }
    shares
        .checked_mul(u128::from(rate))?
        .checked_add(u128::from(RATE_SCALE) - 1)
        .map(|n| n / u128::from(RATE_SCALE))
}

/// The staking program's stake quote: `floor(usdaf × (supply + O) /
/// (balance + O))` (`utils.rs` `convert_to_shares`). `None` where the
/// program refuses: a zero amount, a zero result or an overflow.
pub fn stake_shares(usdaf: u64, balance: u64, supply: u64, offset: u64) -> Option<u64> {
    if usdaf == 0 {
        return None;
    }
    let s = u128::from(supply).checked_add(u128::from(offset))?;
    let v = u128::from(balance).checked_add(u128::from(offset))?;
    let shares = u128::from(usdaf).checked_mul(s)?.checked_div(v)?;
    u64::try_from(shares).ok().filter(|x| *x > 0)
}

/// The staking program's unstake quote: `floor(shares × (balance + O) /
/// (supply + O))` (`utils.rs` `convert_to_assets`). `None` where the
/// program refuses: a zero amount, more shares than the supply, a zero
/// result or an overflow.
pub fn unstake_assets(shares: u64, balance: u64, supply: u64, offset: u64) -> Option<u64> {
    if shares == 0 || shares > supply {
        return None;
    }
    let v = u128::from(balance).checked_add(u128::from(offset))?;
    let s = u128::from(supply).checked_add(u128::from(offset))?;
    let assets = u128::from(shares).checked_mul(v)?.checked_div(s)?;
    u64::try_from(assets).ok().filter(|x| *x > 0)
}

#[cfg(test)]
mod tests;
