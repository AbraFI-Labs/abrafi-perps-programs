//! Test-only (`#[cfg(test)]` in `math/mod.rs`): the funding-rate bound that
//! the test model `FundingIndex::accrue` checks. The on-chain cap is the
//! market's stored rate cap (`set_funding_rate_cap`), not this constant.

/// Maximum funding rate per period in bps (0.1% = 10 bps).
pub const MAX_FUNDING_RATE_BPS: i64 = 10;

/// The maximum funding rate per period in millionths (10 bps = 1_000).
pub fn max_funding_rate_6dec() -> i64 {
    MAX_FUNDING_RATE_BPS * 100
}
