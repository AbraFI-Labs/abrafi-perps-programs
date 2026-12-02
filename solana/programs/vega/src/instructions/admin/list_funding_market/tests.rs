use super::*;

/// The listing's only refusal code for a bad parameter.
fn refused(p: &FundingMarketParams) -> bool {
    match validate_params(p) {
        Err(Error::AnchorError(e)) => {
            e.error_code_number == u32::from(SettlementError::InvalidMarketListing)
        }
        Ok(()) => false,
        Err(other) => panic!("{other:?}"),
    }
}

fn params() -> FundingMarketParams {
    let mut name = [0u8; 32];
    name[..8].copy_from_slice(b"BTC-PERP");
    FundingMarketParams {
        name,
        max_oi_per_side: 1_000_000_000_000,
        funding_period_secs: 3_600,
        taker_fee_ppm: 350,
        maker_fee_ppm: 150,
        max_leverage: 200_000,
        initial_margin_bps: 500,
        maintenance_margin_bps: 250,
        min_order_size: 100,
        oracle_max_conf_bps: 0,
        oracle_max_staleness_secs: 0,
        tick_size: 2_000_000,
        min_notional: 10_000_000,
        customer_cap_bps: 2_000,
        max_fill_deviation_bps: 500,
        max_ioc_lifetime_secs: 60,
        dmm_maker_fee_ppm: -50,
    }
}

#[test]
fn valid_listing_and_its_rules() {
    assert!(validate_params(&params()).is_ok());
    let rules = listing_rules(&params(), 77);
    assert_eq!(rules.status, MarketStatus::Active);
    assert_eq!(rules.status_changed_ts, 77);
    assert_eq!((rules.tick, rules.min_notional), (2_000_000, 10_000_000));
    assert_eq!((rules.customer_cap_bps, rules.max_fill_deviation_bps), (2_000, 500));
    assert_eq!((rules.max_ioc_lifetime_secs, rules.dmm_maker_fee_ppm), (60, -50));
    assert_eq!((rules.revision, rules.fee_revision, rules.designated_count), (0, 0, 0));
    assert_eq!(MarketRules::decode(&rules.encode().unwrap()), Some(rules));
}

#[test]
fn tick_series_boundaries() {
    for tick in [1u64, 2, 5, 10, 20, 50, 10_000, 5_000_000] {
        assert!(validate_params(&FundingMarketParams { tick_size: tick, ..params() }).is_ok(), "{tick}");
    }
    for tick in [0u64, 3, 4, 6, 25, 30, 15_000] {
        assert!(refused(&FundingMarketParams { tick_size: tick, ..params() }), "{tick}");
    }
}

#[test]
fn rules_field_boundaries() {
    let ok = [
        FundingMarketParams { min_notional: 1, ..params() },
        FundingMarketParams { min_notional: market_rules::MAX_MIN_NOTIONAL, ..params() },
        FundingMarketParams { tick_size: market_rules::MAX_TICK, ..params() },
        FundingMarketParams { customer_cap_bps: 0, ..params() },
        FundingMarketParams { customer_cap_bps: 10_000, ..params() },
        FundingMarketParams { max_fill_deviation_bps: 1, ..params() },
        FundingMarketParams { max_fill_deviation_bps: 10_000, ..params() },
        FundingMarketParams { max_ioc_lifetime_secs: 1, ..params() },
        FundingMarketParams { max_ioc_lifetime_secs: 3_600, ..params() },
    ];
    for p in ok {
        assert!(validate_params(&p).is_ok(), "{p:?}");
    }
    let bad = [
        FundingMarketParams { min_notional: 0, ..params() },
        FundingMarketParams { min_notional: market_rules::MAX_MIN_NOTIONAL + 1, ..params() },
        FundingMarketParams { tick_size: market_rules::MAX_TICK * 2, ..params() },
        FundingMarketParams { customer_cap_bps: 10_001, ..params() },
        FundingMarketParams { max_fill_deviation_bps: 0, ..params() },
        FundingMarketParams { max_fill_deviation_bps: 10_001, ..params() },
        FundingMarketParams { max_ioc_lifetime_secs: 0, ..params() },
        FundingMarketParams { max_ioc_lifetime_secs: 3_601, ..params() },
    ];
    for p in bad {
        assert!(refused(&p), "{p:?}");
    }
}

#[test]
fn designated_rate_lies_between_minus_taker_and_maker() {
    // Upper bound: the ordinary maker rate itself.
    assert!(validate_params(&FundingMarketParams { dmm_maker_fee_ppm: 150, ..params() }).is_ok());
    assert!(refused(&FundingMarketParams { dmm_maker_fee_ppm: 151, ..params() }));
    // Lower bound: a rebate equal to the taker fee.
    assert!(validate_params(&FundingMarketParams { dmm_maker_fee_ppm: -350, ..params() }).is_ok());
    assert!(refused(&FundingMarketParams { dmm_maker_fee_ppm: -351, ..params() }));
    // With a rebating ordinary maker the designated rate may not exceed it.
    let rebating = FundingMarketParams { maker_fee_ppm: -20, ..params() };
    assert!(validate_params(&FundingMarketParams { dmm_maker_fee_ppm: -20, ..rebating }).is_ok());
    assert!(refused(&FundingMarketParams { dmm_maker_fee_ppm: -19, ..rebating }));
    // Extremes of the type never overflow the check.
    let zero_taker = FundingMarketParams { taker_fee_ppm: 0, maker_fee_ppm: 0, ..params() };
    assert!(refused(&FundingMarketParams { dmm_maker_fee_ppm: i16::MIN, ..zero_taker }));
    assert!(validate_params(&FundingMarketParams { dmm_maker_fee_ppm: 0, ..zero_taker }).is_ok());
}
