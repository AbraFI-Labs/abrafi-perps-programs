//! The sUSDaf settlement rate. Vega uses it; vega-liquidity does not yet (it has no rate reader and no dependency on it).
//!
//! Vega holds sUSDaf (the sUSDaf instance of the `abrafi-staking-liquid`
//! program) and keeps its books in USD. This crate turns the staking
//! program's two public accounts into a rate (USDaf per share × 10^9) and
//! bounds that rate with a guard:
//!
//! - [`layout`]: checks of the staking state, the staking vault and the
//!   sUSDaf mint on their raw bytes, and the balance and supply they give;
//! - [`guard`]: the reading (`(balance + O) × 10^9 / (supply + O)`, the
//!   staking program's own redemption price with its virtual offset `O`),
//!   the Valid / Alarm / Broken states and the anchor refresh;
//! - [`convert`]: USD ↔ share conversions at a rate, rounded in the
//!   direction the caller names.
//!
//! It has no dependencies: keys are `[u8; 32]` and accounts are byte slices,
//! so each program that uses it maps the errors to its own codes and all of
//! them share the same checks and maths.
#![forbid(unsafe_code)]

pub mod convert;
pub mod guard;
pub mod layout;

/// A 32-byte account key.
pub type Key = [u8; 32];

/// The rate's fixed-point scale: USDaf per sUSDaf × 10^9.
pub const RATE_SCALE: u64 = 1_000_000_000;
/// Basis points in one.
pub const BPS: u64 = 10_000;
/// Seconds in the growth bound's year (365 days, as interest).
pub const YEAR_SECS: u64 = 365 * 86_400;
/// Decimals of USDaf and sUSDaf. sUSDaf takes USDaf's decimals at the
/// staking program's `initialize`, and Vega settles in 6-decimal atoms.
pub const SETTLEMENT_DECIMALS: u8 = 6;

/// The staking program's virtual offset for a mint with `decimals`:
/// `10^decimals` (`utils.rs` `virtual_offset_for`). `None` if it does not fit
/// a `u64`.
pub fn virtual_offset(decimals: u8) -> Option<u64> {
    10u64.checked_pow(u32::from(decimals))
}

#[cfg(test)]
mod tests;
