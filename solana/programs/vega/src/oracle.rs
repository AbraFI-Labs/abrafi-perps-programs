//! Market price tolerances. Prices themselves come from vega-oracle feeds
//! (`oracle_feed`); Vega writes no prices.

/// Default staleness tolerance (seconds) of a market's index and mark.
pub const PYTH_DEFAULT_MAX_STALENESS_SECS: i64 = 60;
/// Default max confidence as a fraction of price, in bps (2% = 200 bps). A wider
/// confidence interval than this is rejected as too uncertain.
pub const PYTH_DEFAULT_MAX_CONF_BPS: u64 = 200;

/// Upper sanity bound on any price Vega reads: $1,000,000,000 at 6 decimals.
/// Far above any asset in the market universe, so a units error (for example
/// an 8-decimal mantissa in a 6-decimal feed) still trips.
pub const MAX_PUBLISHED_PRICE_6DEC: u64 = 1_000_000_000_000_000;

/// Resolve the effective max-confidence (bps) for a market: the configured
/// value when non-zero, otherwise the program default. Keeps a single source of
/// truth so the handler and tests agree.
pub fn effective_max_conf_bps(configured: u64) -> u64 {
    if configured == 0 {
        PYTH_DEFAULT_MAX_CONF_BPS
    } else {
        configured
    }
}

/// Resolve the effective max-staleness (secs) for a market: the configured
/// value when positive, otherwise the program default.
pub fn effective_max_staleness_secs(configured: i64) -> i64 {
    if configured <= 0 {
        PYTH_DEFAULT_MAX_STALENESS_SECS
    } else {
        configured
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_effective_thresholds_fall_back_to_defaults() {
        assert_eq!(effective_max_conf_bps(0), PYTH_DEFAULT_MAX_CONF_BPS);
        assert_eq!(effective_max_conf_bps(500), 500);
        assert_eq!(
            effective_max_staleness_secs(0),
            PYTH_DEFAULT_MAX_STALENESS_SECS
        );
        assert_eq!(
            effective_max_staleness_secs(-5),
            PYTH_DEFAULT_MAX_STALENESS_SECS
        );
        assert_eq!(effective_max_staleness_secs(120), 120);
    }
}
