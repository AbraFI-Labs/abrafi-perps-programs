use super::*;
use crate::instructions::settlement::auth::order::*;

fn pk(n: u8) -> Pubkey {
    Pubkey::new_from_array([n; 32])
}

fn order() -> SignedOrder {
    SignedOrder {
        market: "SOL-PERP".into(),
        side: SIDE_BUY,
        otype: OTYPE_LIMIT,
        limit_price: 150_000_000,
        trigger_price: 0,
        trigger_source: TRIGGER_SOURCE_NONE,
        trigger_direction: TRIGGER_DIRECTION_NONE,
        trigger_max_age_secs: 0,
        size: 10,
        tif: TIF_GTC,
        reduce_only: false,
        post_only: false,
        margin_mode: MARGIN_CROSS,
        leverage_bps: 100_000,
        initial_margin_bps: 0,
        client_order_id: 42,
        parent_order_id: 0,
        oco_group_id: 0,
        trader: pk(1),
        account_index: 0,
        agent: pk(2),
        nonce: 7,
        expiry: 2_000_000_000,
    }
}

fn blank_nonce() -> AgentNonce {
    unsafe { std::mem::zeroed() }
}

/// Asserts that `r` failed with exactly `expected`.
#[track_caller]
fn err<T: std::fmt::Debug>(r: Result<T>, expected: SignedOrderError) {
    match r.unwrap_err() {
        anchor_lang::error::Error::AnchorError(e) => {
            assert_eq!(e.error_code_number, u32::from(expected), "{}", e.error_name)
        }
        other => panic!("expected {expected:?}, got {other:?}"),
    }
}

#[test]
fn isolated_sizing_leverage_and_explicit_max_cap() {
    for side in [SIDE_BUY, SIDE_SELL] {
        let mut o = order();
        o.side = side;
        o.margin_mode = MARGIN_ISOLATED;
        assert_eq!(
            effective_initial_margin_bps(&o, 200_000, 500).unwrap(),
            1000
        );
        o.leverage_bps = 0;
        o.initial_margin_bps = 500;
        err(
            effective_initial_margin_bps(&o, 100_000, 500),
            SignedOrderError::LeverageAboveMarketMax,
        );
    }
}

#[test]
fn isolated_sizing_explicit_cap_without_leverage() {
    let mut o = order();
    o.margin_mode = MARGIN_ISOLATED;
    o.leverage_bps = 0;
    o.initial_margin_bps = 500;
    err(
        effective_initial_margin_bps(&o, 100_000, 500),
        SignedOrderError::LeverageAboveMarketMax,
    );
}

#[test]
fn margin_cross_exact() {
    assert_eq!(
        effective_initial_margin_bps(&order(), 100_000, 1000).unwrap(),
        1000
    );
}

#[test]
fn margin_cross_rejects_market_cap() {
    let mut o = order();
    o.leverage_bps = 200_000;
    err(
        effective_initial_margin_bps(&o, 100_000, 500),
        SignedOrderError::LeverageAboveMarketMax,
    );
}

#[test]
fn margin_cross_rejects_below_market_imf() {
    err(
        effective_initial_margin_bps(&order(), 100_000, 1001),
        SignedOrderError::MarginBelowMarketMin,
    );
}

#[test]
fn margin_isolated_exact() {
    let mut o = order();
    o.margin_mode = MARGIN_ISOLATED;
    o.leverage_bps = 0;
    o.initial_margin_bps = 2500;
    assert_eq!(
        effective_initial_margin_bps(&o, 100_000, 1000).unwrap(),
        2500
    );
}

#[test]
fn margin_isolated_rejects_below_market() {
    let mut o = order();
    o.margin_mode = MARGIN_ISOLATED;
    o.leverage_bps = 0;
    o.initial_margin_bps = 500;
    err(
        effective_initial_margin_bps(&o, 100_000, 1000),
        SignedOrderError::LeverageAboveMarketMax,
    );
    err(
        effective_initial_margin_bps(&o, 1_000_000, 1000),
        SignedOrderError::MarginBelowMarketMin,
    );
}

#[test]
fn post_only_maker_ok() {
    assert_post_only_role(true, FillRole::Maker).unwrap();
}

#[test]
fn post_only_taker_rejected() {
    err(
        assert_post_only_role(true, FillRole::Taker),
        SignedOrderError::PostOnlyTookLiquidity,
    );
}

fn trigger(direction: u8, source: u8) -> SignedOrder {
    let mut o = order();
    o.otype = OTYPE_STOP_MARKET;
    o.trigger_price = 100;
    o.trigger_source = source;
    o.trigger_direction = direction;
    o.trigger_max_age_secs = 30;
    o.parent_order_id = 8;
    o
}

#[test]
fn trigger_above_inclusive() {
    assert_trigger_crossed(
        &trigger(TRIGGER_DIRECTION_ABOVE, TRIGGER_SOURCE_MARK),
        TRIGGER_SOURCE_MARK,
        100,
        990,
        1000,
    )
    .unwrap();
}

#[test]
fn trigger_below_inclusive() {
    assert_trigger_crossed(
        &trigger(TRIGGER_DIRECTION_BELOW, TRIGGER_SOURCE_INDEX),
        TRIGGER_SOURCE_INDEX,
        100,
        990,
        1000,
    )
    .unwrap();
}

#[test]
fn trigger_not_crossed() {
    err(
        assert_trigger_crossed(
            &trigger(TRIGGER_DIRECTION_ABOVE, TRIGGER_SOURCE_MARK),
            TRIGGER_SOURCE_MARK,
            99,
            990,
            1000,
        ),
        SignedOrderError::TriggerNotCrossed,
    );
}

#[test]
fn trigger_wrong_source() {
    err(
        assert_trigger_crossed(
            &trigger(TRIGGER_DIRECTION_ABOVE, TRIGGER_SOURCE_MARK),
            TRIGGER_SOURCE_INDEX,
            101,
            990,
            1000,
        ),
        SignedOrderError::TriggerSourceMismatch,
    );
}

#[test]
fn trigger_last_rejected() {
    err(
        assert_trigger_crossed(
            &trigger(TRIGGER_DIRECTION_ABOVE, TRIGGER_SOURCE_LAST),
            TRIGGER_SOURCE_LAST,
            101,
            990,
            1000,
        ),
        SignedOrderError::TriggerSourceUnsupported,
    );
}

#[test]
fn trigger_stale_rejected() {
    err(
        assert_trigger_crossed(
            &trigger(TRIGGER_DIRECTION_ABOVE, TRIGGER_SOURCE_MARK),
            TRIGGER_SOURCE_MARK,
            101,
            969,
            1000,
        ),
        SignedOrderError::TriggerOracleStale,
    );
    err(
        assert_trigger_crossed(
            &trigger(TRIGGER_DIRECTION_ABOVE, TRIGGER_SOURCE_MARK),
            TRIGGER_SOURCE_MARK,
            101,
            1001,
            1000,
        ),
        SignedOrderError::TriggerOracleStale,
    );
}

#[test]
fn non_trigger_ignores_oracle() {
    assert_trigger_crossed(&order(), TRIGGER_SOURCE_MARK, 0, 0, 1000).unwrap();
}

#[test]
fn gtc_partial_then_full() {
    assert_eq!(tif_progress(TIF_GTC, 10, 0, 4).unwrap(), (4, false));
    assert_eq!(tif_progress(TIF_GTC, 10, 4, 6).unwrap(), (10, true));
}

#[test]
fn overfill_rejected() {
    err(tif_progress(TIF_GTC, 10, 7, 4), SignedOrderError::OverFill);
}

/// An IOC accumulates like a GTC: a later pair of its matching event states
/// the prior filled size and fills up to the signed size, never beyond.
#[test]
fn ioc_accumulates_across_fills() {
    assert_eq!(tif_progress(TIF_IOC, 10, 0, 4).unwrap(), (4, false));
    assert_eq!(tif_progress(TIF_IOC, 10, 4, 3).unwrap(), (7, false));
    assert_eq!(tif_progress(TIF_IOC, 10, 7, 3).unwrap(), (10, true));
    err(tif_progress(TIF_IOC, 10, 7, 4), SignedOrderError::OverFill);
    err(tif_progress(TIF_IOC, 10, 10, 1), SignedOrderError::OverFill);
}

/// An IOC's signed expiry may be at most the market's lifetime after the
/// fill's time, inclusive; other orders are not bound, and a fill time so
/// late that it overflows when the lifetime is added is refused.
#[test]
fn ioc_lifetime_bound() {
    let mut o = order();
    o.tif = TIF_IOC;
    o.expiry = 1_060;
    assert_ioc_lifetime(&o, 1_000, 60).unwrap();
    err(
        assert_ioc_lifetime(&o, 1_000, 59),
        SignedOrderError::IocLifetimeTooLong,
    );
    err(
        assert_ioc_lifetime(&o, 999, 60),
        SignedOrderError::IocLifetimeTooLong,
    );
    for tif in [TIF_GTC, TIF_FOK] {
        o.tif = tif;
        assert_ioc_lifetime(&o, 1_000, 1).unwrap();
    }
    o.tif = TIF_IOC;
    err(
        assert_ioc_lifetime(&o, i64::MAX, 60),
        SignedOrderError::ArithmeticOverflow,
    );
}

#[test]
fn fok_full_only() {
    err(
        tif_progress(TIF_FOK, 10, 0, 9),
        SignedOrderError::FokPartial,
    );
    err(
        tif_progress(TIF_FOK, 10, 1, 9),
        SignedOrderError::FokPartial,
    );
    assert_eq!(tif_progress(TIF_FOK, 10, 0, 10).unwrap(), (10, true));
}

#[test]
fn limit_buy_and_sell_bounds() {
    let o = order();
    assert_limit_price(&o, 149_000_000).unwrap();
    err(
        assert_limit_price(&o, 151_000_000),
        SignedOrderError::LimitPriceViolation,
    );
    let mut s = o;
    s.side = SIDE_SELL;
    assert_limit_price(&s, 151_000_000).unwrap();
    err(
        assert_limit_price(&s, 149_000_000),
        SignedOrderError::LimitPriceViolation,
    );
    err(
        assert_limit_price(&s, 0),
        SignedOrderError::FillInconsistent,
    );
}

/// A market-type order is bounded by its signed worst price exactly as a
/// limit is by its limit: a market buy filled above it, or a market sell
/// below it, is refused.
#[test]
fn market_orders_are_bounded_by_their_worst_price() {
    for otype in [OTYPE_MARKET, OTYPE_STOP_MARKET, OTYPE_TAKE_MARKET] {
        let mut buy = order();
        buy.otype = otype;
        assert_limit_price(&buy, 150_000_000).unwrap();
        err(
            assert_limit_price(&buy, 150_000_001),
            SignedOrderError::LimitPriceViolation,
        );
        let mut sell = buy.clone();
        sell.side = SIDE_SELL;
        assert_limit_price(&sell, 150_000_000).unwrap();
        err(
            assert_limit_price(&sell, 149_999_999),
            SignedOrderError::LimitPriceViolation,
        );
    }
}

#[test]
fn fill_pair_guards() {
    let m = order();
    let mut t = order();
    t.side = SIDE_SELL;
    t.trader = pk(3);
    t.agent = pk(4);
    t.nonce = 8;
    assert_fill_pair(&m, &t, 150_000_000, 5).unwrap();
    err(
        assert_fill_pair(&m, &t, 0, 5),
        SignedOrderError::FillInconsistent,
    );
    err(
        assert_fill_pair(&m, &t, 150_000_000, 0),
        SignedOrderError::FillInconsistent,
    );
    err(
        assert_fill_pair(&m, &t, 150_000_000, 11),
        SignedOrderError::OverFill,
    );
    err(
        assert_fill_pair(&m, &t, 150_000_001, 5),
        SignedOrderError::LimitPriceViolation,
    );
    let mut same = t.clone();
    same.side = SIDE_BUY;
    err(
        assert_fill_pair(&m, &same, 150_000_000, 5),
        SignedOrderError::SidesNotOpposite,
    );
    let mut other = t.clone();
    other.market = "BTC-PERP".into();
    err(
        assert_fill_pair(&m, &other, 150_000_000, 5),
        SignedOrderError::MarketMismatch,
    );
    t.trader = m.trader;
    err(
        assert_fill_pair(&m, &t, 150_000_000, 5),
        SignedOrderError::SelfMatch,
    );
}

#[test]
fn watermark_monotonic() {
    let mut n = blank_nonce();
    initialize_nonce_state(&mut n, pk(1), pk(2), 1).unwrap();
    advance_cancel_watermark(&mut n, 5).unwrap();
    err(
        advance_cancel_watermark(&mut n, 5),
        SignedOrderError::NonMonotonicWatermark,
    );
    err(
        advance_cancel_watermark(&mut n, 4),
        SignedOrderError::NonMonotonicWatermark,
    );
    advance_cancel_watermark(&mut n, 6).unwrap();
}

#[test]
fn digest_is_stable_and_field_sensitive() {
    let a = order_digest(&order()).unwrap();
    let mut o = order();
    o.parent_order_id = 1;
    assert_ne!(a, order_digest(&o).unwrap());
}

#[test]
fn account_lengths_cover_serialized_values() {
    let n = blank_nonce();
    assert!(AgentNonce::try_to_vec(&n).unwrap().len() + 8 <= AgentNonce::LEN);
}
