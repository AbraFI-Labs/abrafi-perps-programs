//! The settlement rate's use inside an instruction: which reading a path may
//! run on, and the USD ↔ share conversions with Vega's errors.
//!
//! The maths is `crates/settlement-rate` (shared with vega-liquidity); this
//! module only maps its results to Vega's codes. Rates are USDaf per share
//! × 10^9; amounts are 6-decimal atoms or the same numerator at a finer
//! scale (the conversions are scale-free).
//!
//! Which reading a path accepts:
//! - [`require_valid`]: paths that add risk or release value (fills,
//!   gain payouts, withdrawals with positions, lending) refuse an Alarm
//!   (`SettlementRateAlarm`);
//! - `RateRead::protective` (the reading's rate): liquidation, repayments,
//!   forced sales and exit-only copy chunks run in Alarm at the (lower) reading; such a path
//!   that settles through the fill phases pays no queued gain while the
//!   reading is Alarm (`PhaseState::hold_gains`, set by the copy chunk,
//!   the liquidation fill and position ADL):
//!   gains stay queued for a Valid reading;
//! - nothing converts on a Broken reading (`SettlementRateUnavailable`,
//!   raised by `SettlementRate::read`).
use crate::errors::SettlementRateError;
use anchor_lang::prelude::*;
use settlement_rate::convert;
use settlement_rate::guard::{RateState, Reading};

pub use settlement_rate::guard::{GuardSettings, RateState as SettlementRateState};
pub use settlement_rate::RATE_SCALE;

/// The rate of a path that needs a Valid reading.
pub fn require_valid(reading: &Reading) -> Result<u64> {
    require!(
        reading.state == RateState::Valid,
        SettlementRateError::SettlementRateAlarm
    );
    Ok(reading.rate)
}

fn conversion(v: Option<u128>) -> Result<u128> {
    v.ok_or_else(|| error!(SettlementRateError::ShareConversion))
}

/// Shares a user pays or owes for `usd`, rounded up.
pub fn usd_to_shares_ceil(usd: u128, rate: u64) -> Result<u128> {
    conversion(convert::usd_to_shares_ceil(usd, rate))
}

/// Shares a user receives for `usd`, rounded down.
pub fn usd_to_shares_floor(usd: u128, rate: u64) -> Result<u128> {
    conversion(convert::usd_to_shares_floor(usd, rate))
}

/// The USD value of `shares`, rounded down.
pub fn shares_to_usd_floor(shares: u128, rate: u64) -> Result<u128> {
    conversion(convert::shares_to_usd_floor(shares, rate))
}

/// The USD owed for `shares` drawn, rounded up.
pub fn shares_to_usd_ceil(shares: u128, rate: u64) -> Result<u128> {
    conversion(convert::shares_to_usd_ceil(shares, rate))
}

#[cfg(test)]
mod tests;
