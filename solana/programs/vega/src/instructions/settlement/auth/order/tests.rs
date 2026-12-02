use super::*;

fn pk(b: u8) -> Pubkey {
    Pubkey::new_from_array([b; 32])
}

/// A fully valid GTC limit buy, cross 10x. Base for mutation tests.
fn base() -> SignedOrder {
    SignedOrder {
        market: "SOL-PERP".to_string(),
        side: SIDE_BUY,
        otype: OTYPE_LIMIT,
        limit_price: 150_000_000, // $150
        trigger_price: 0,
        trigger_source: TRIGGER_SOURCE_NONE,
        trigger_direction: TRIGGER_DIRECTION_NONE,
        trigger_max_age_secs: 0,
        size: 2_000_000, // 2 SOL
        tif: TIF_GTC,
        reduce_only: false,
        post_only: false,
        margin_mode: MARGIN_CROSS,
        leverage_bps: 100_000, // 10x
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

const NOW: i64 = 1_753_000_000;
const REF: u64 = 150_000_000;

fn ok(o: &SignedOrder) {
    validate_order(o, NOW, REF).unwrap();
}

/// Asserts that `o` is refused with exactly `expected`.
#[track_caller]
fn bad(o: &SignedOrder, expected: OrderError) {
    match validate_order(o, NOW, REF).unwrap_err() {
        anchor_lang::error::Error::AnchorError(e) => {
            assert_eq!(e.error_code_number, u32::from(expected), "{}", e.error_name)
        }
        other => panic!("expected {expected:?}, got {other:?}"),
    }
}

fn configure_trigger(o: &mut SignedOrder) {
    o.trigger_source = TRIGGER_SOURCE_MARK;
    o.trigger_max_age_secs = 30;
    o.trigger_direction = match (is_stop(o.otype), o.side) {
        (true, SIDE_BUY) | (false, SIDE_SELL) => TRIGGER_DIRECTION_ABOVE,
        (true, SIDE_SELL) | (false, SIDE_BUY) => TRIGGER_DIRECTION_BELOW,
        _ => unreachable!("valid trigger side/type"),
    };
}

// ── happy paths across the whole matrix ─────────────────────────────

#[test]
fn valid_base_limit() {
    ok(&base());
}

#[test]
fn valid_every_type_side_tif_combo() {
    for side in [SIDE_BUY, SIDE_SELL] {
        for otype in [
            OTYPE_MARKET,
            OTYPE_LIMIT,
            OTYPE_STOP_MARKET,
            OTYPE_STOP_LIMIT,
            OTYPE_TAKE_MARKET,
            OTYPE_TAKE_LIMIT,
        ] {
            for tif in [TIF_GTC, TIF_IOC, TIF_FOK] {
                let mut o = base();
                o.side = side;
                o.otype = otype;
                o.tif = tif;
                // Every type signs a price: the limit, or a market type's worst price.
                o.limit_price = REF;
                o.trigger_price = if is_trigger_type(otype) {
                    // pick the direction-correct side of REF
                    match (
                        is_trigger_type(otype)
                            && matches!(otype, OTYPE_STOP_MARKET | OTYPE_STOP_LIMIT),
                        side,
                    ) {
                        (true, SIDE_BUY) => REF + 1,
                        (true, _) => REF - 1,
                        (false, SIDE_BUY) => REF - 1,
                        (false, _) => REF + 1,
                    }
                } else {
                    0
                };
                if is_trigger_type(otype) {
                    configure_trigger(&mut o);
                }
                ok(&o);
            }
        }
    }
}

#[test]
fn valid_isolated_initial_margin_sizing() {
    let mut o = base();
    o.margin_mode = MARGIN_ISOLATED;
    o.leverage_bps = 0;
    o.initial_margin_bps = 500; // 5% initial margin
    ok(&o);
}

#[test]
fn valid_oco_pair_fields() {
    let mut o = base();
    o.oco_group_id = 99;
    o.client_order_id = 7;
    ok(&o);
}

// ── enum rejection (exhaustive-ish sweep of invalid discriminants) ──

#[test]
fn rejects_bad_enums() {
    for v in [2u8, 3, 17, 255] {
        let mut o = base();
        o.side = v;
        bad(&o, OrderError::InvalidSide);
    }
    for v in [6u8, 7, 100, 255] {
        let mut o = base();
        o.otype = v;
        bad(&o, OrderError::InvalidOrderType);
    }
    for v in [3u8, 4, 255] {
        let mut o = base();
        o.tif = v;
        bad(&o, OrderError::InvalidTimeInForce);
    }
    for v in [2u8, 3, 255] {
        let mut o = base();
        o.margin_mode = v;
        bad(&o, OrderError::InvalidMarginMode);
    }
}

// ── market symbol / delimiter injection ─────────────────────────────

#[test]
fn rejects_bad_market_symbols() {
    for m in [
        "",                                  // empty
        "SOL|PERP",                          // pipe injection
        "SOL\u{0}PERP",                      // NUL
        "SOL\nPERP",                         // control char
        "SÖL-PERP",                          // non-ASCII
        "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", // 33 chars > max
    ] {
        let mut o = base();
        o.market = m.to_string();
        bad(&o, OrderError::InvalidMarketSymbol);
        assert!(canonical_order_message(&o).is_err());
    }
}

#[test]
fn delimiter_injection_cannot_alias_two_orders() {
    // If markets could contain '|', "A|1" with size prefix could collide
    // with market "A" and shifted fields. Prove the encoder refuses.
    let mut o = base();
    o.market = "A|buy".into();
    assert!(canonical_order_message(&o).is_err());
    // And two distinct valid orders never share bytes:
    let a = base();
    let mut b = base();
    b.nonce += 1;
    assert_ne!(
        canonical_order_message(&a).unwrap(),
        canonical_order_message(&b).unwrap()
    );
}

// ── price shape rules ────────────────────────────────────────────────

/// A market, stop-market or take-market order without a worst price is
/// refused, and with one it validates.
#[test]
fn market_types_require_a_worst_price() {
    for otype in [OTYPE_MARKET, OTYPE_STOP_MARKET, OTYPE_TAKE_MARKET] {
        let mut o = base();
        o.otype = otype;
        if is_trigger_type(otype) {
            o.trigger_price = if otype == OTYPE_STOP_MARKET {
                REF + 1
            } else {
                REF - 1
            };
            configure_trigger(&mut o);
        }
        ok(&o);
        o.limit_price = 0;
        bad(&o, OrderError::MissingWorstPrice);
        assert_eq!(u32::from(OrderError::MissingWorstPrice), 7328);
    }
}

/// A market order's notional is checked at its worst price: a worst price
/// that overflows the notional is refused like a limit that does.
#[test]
fn market_notional_uses_the_worst_price() {
    let mut o = base();
    o.otype = OTYPE_MARKET;
    o.size = u64::MAX;
    o.limit_price = 2_000_000;
    bad(&o, OrderError::NotionalOverflow);
    o.limit_price = 1_000_000;
    ok(&o);
}

#[test]
fn limit_orders_require_limit_price() {
    let mut o = base();
    o.limit_price = 0;
    bad(&o, OrderError::MissingLimitPrice);
}

#[test]
fn non_trigger_orders_must_not_carry_trigger_price() {
    let mut o = base();
    o.trigger_price = REF + 1;
    bad(&o, OrderError::UnexpectedTriggerPrice);
}

#[test]
fn trigger_orders_require_trigger_price() {
    let mut o = base();
    o.otype = OTYPE_STOP_LIMIT;
    configure_trigger(&mut o);
    o.trigger_price = 0;
    bad(&o, OrderError::MissingTriggerPrice);
}

// ── trigger direction ───────────────────────────────────────────────

#[test]
fn trigger_direction_rules() {
    // stop-buy: trigger must be ABOVE ref
    let mut o = base();
    o.otype = OTYPE_STOP_MARKET;
    configure_trigger(&mut o);
    o.trigger_price = REF - 1;
    bad(&o, OrderError::TriggerDirectionInvalid);
    o.trigger_price = REF + 1;
    ok(&o);
    // equal-to-ref rejected
    o.trigger_price = REF;
    bad(&o, OrderError::TriggerDirectionInvalid);

    // stop-sell: below ref
    o.side = SIDE_SELL;
    configure_trigger(&mut o);
    o.trigger_price = REF + 1;
    bad(&o, OrderError::TriggerDirectionInvalid);
    o.trigger_price = REF - 1;
    ok(&o);

    // take-buy: below ref
    let mut t = base();
    t.otype = OTYPE_TAKE_LIMIT;
    configure_trigger(&mut t);
    t.trigger_price = REF + 1;
    bad(&t, OrderError::TriggerDirectionInvalid);
    t.trigger_price = REF - 1;
    ok(&t);

    // take-sell: above ref
    t.side = SIDE_SELL;
    configure_trigger(&mut t);
    t.trigger_price = REF - 1;
    bad(&t, OrderError::TriggerDirectionInvalid);
    t.trigger_price = REF + 1;
    ok(&t);
}

#[test]
fn trigger_direction_skipped_when_ref_unknown() {
    let mut o = base();
    o.otype = OTYPE_STOP_MARKET;
    configure_trigger(&mut o);
    o.trigger_price = 1; // "wrong" side of any live ref
    validate_order(&o, NOW, 0).unwrap(); // ref=0 → skip direction
}

// ── flag conflicts ──────────────────────────────────────────────────

#[test]
fn reduce_only_plus_post_only_rejected() {
    let mut o = base();
    o.reduce_only = true;
    o.post_only = true;
    bad(&o, OrderError::ReducePostConflict);
}

#[test]
fn post_only_rules() {
    // post-only + market execution → reject (all three market-exec types)
    for otype in [OTYPE_MARKET, OTYPE_STOP_MARKET, OTYPE_TAKE_MARKET] {
        let mut o = base();
        o.post_only = true;
        o.otype = otype;
        o.trigger_price = if is_trigger_type(otype) {
            if is_trigger_type(otype) && otype == OTYPE_STOP_MARKET {
                REF + 1
            } else {
                REF - 1
            }
        } else {
            0
        };
        if is_trigger_type(otype) {
            configure_trigger(&mut o);
        }
        bad(&o, OrderError::PostOnlyOnMarket);
    }
    // post-only + IOC/FOK → reject; + GTC limit → ok
    let mut o = base();
    o.post_only = true;
    o.tif = TIF_IOC;
    bad(&o, OrderError::PostOnlyInvalid);
    o.tif = TIF_FOK;
    bad(&o, OrderError::PostOnlyInvalid);
    o.tif = TIF_GTC;
    ok(&o);
}

#[test]
fn reduce_only_alone_is_fine_even_on_market() {
    let mut o = base();
    o.reduce_only = true;
    o.otype = OTYPE_MARKET;
    o.tif = TIF_IOC;
    ok(&o);
}

// ── margin sizing / leverage bounds ─────────────────────────────────

#[test]
fn margin_sizing_exactly_one() {
    let mut o = base();
    o.leverage_bps = 0;
    o.initial_margin_bps = 0;
    bad(&o, OrderError::MarginSizingConflict); // neither
    o.leverage_bps = 100_000;
    o.initial_margin_bps = 500;
    bad(&o, OrderError::MarginSizingConflict); // both
}

#[test]
fn leverage_bounds() {
    let mut o = base();
    o.leverage_bps = MIN_LEVERAGE_BPS - 1; // <1x
    bad(&o, OrderError::LeverageOutOfBounds);
    o.leverage_bps = MIN_LEVERAGE_BPS;
    ok(&o);
    o.leverage_bps = MAX_LEVERAGE_BPS;
    ok(&o);
    o.leverage_bps = MAX_LEVERAGE_BPS + 1; // >100x
    bad(&o, OrderError::LeverageOutOfBounds);
}

#[test]
fn initial_margin_bounds_and_isolated_requirement() {
    let mut o = base();
    o.leverage_bps = 0;
    o.margin_mode = MARGIN_ISOLATED;
    o.initial_margin_bps = MIN_INITIAL_MARGIN_BPS - 1;
    bad(&o, OrderError::InitialMarginOutOfBounds);
    o.initial_margin_bps = MIN_INITIAL_MARGIN_BPS;
    ok(&o);
    o.initial_margin_bps = MAX_INITIAL_MARGIN_BPS;
    ok(&o);
    o.initial_margin_bps = MAX_INITIAL_MARGIN_BPS + 1;
    bad(&o, OrderError::InitialMarginOutOfBounds);
    // cross + initial_margin sizing → reject
    o.initial_margin_bps = 500;
    o.margin_mode = MARGIN_CROSS;
    bad(&o, OrderError::InitialMarginRequiresIsolated);
}

// ── expiry / nonce / size ───────────────────────────────────────────

#[test]
fn expiry_rules() {
    let mut o = base();
    o.expiry = 0;
    bad(&o, OrderError::MissingExpiry);
    o.expiry = NOW; // now == expiry → expired
    bad(&o, OrderError::OrderExpired);
    o.expiry = NOW + 1;
    ok(&o);
    assert!(validate_order(&base(), i64::MAX, REF).is_err());
}

#[test]
fn zero_size_and_zero_nonce_rejected() {
    let mut o = base();
    o.size = 0;
    bad(&o, OrderError::ZeroSize);
    let mut o = base();
    o.nonce = 0;
    bad(&o, OrderError::ZeroNonce);
}

// ── OCO ─────────────────────────────────────────────────────────────

#[test]
fn oco_requires_client_id() {
    let mut o = base();
    o.oco_group_id = 5;
    o.client_order_id = 0;
    bad(&o, OrderError::MissingClientOrderId);
    o.client_order_id = 1;
    ok(&o);
}

// ── overflow ────────────────────────────────────────────────────────

#[test]
fn notional_overflow_rejected() {
    let mut o = base();
    o.size = u64::MAX;
    o.limit_price = u64::MAX; // size*price overflows even u128/1e6 > u64
    bad(&o, OrderError::NotionalOverflow);
    // u128 product itself can't overflow (u64*u64 fits u128) but the
    // /1e6 result exceeding u64 must still reject:
    let mut o = base();
    o.size = u64::MAX;
    o.limit_price = 2_000_000; // notional ≈ 2 * u64::MAX / 1 → > u64::MAX
    bad(&o, OrderError::NotionalOverflow);
    // and a large-but-fine order passes
    let mut o = base();
    o.size = 1_000_000_000_000; // 1M units
    o.limit_price = 1_000_000_000; // $1000
    ok(&o);
}

// ── canonical digest determinism / structure ────────────────────────

#[test]
fn digest_is_deterministic_and_versioned() {
    let o = base();
    let a = canonical_order_message(&o).unwrap();
    let b = canonical_order_message(&o.clone()).unwrap();
    assert_eq!(a, b);
    let s = String::from_utf8(a).unwrap();
    assert!(s.starts_with("vega-order|SOL-PERP|buy|limit|"));
    // exact field count: 22 pipes → 23 tokens (flags fused as one token)
    assert_eq!(s.matches('|').count(), 22);
}

#[test]
fn digest_pinned_vector() {
    // Pinned end-to-end vector — any byte change here is a consensus break.
    // A change that alters the token count keeps the prefix: no message of
    // one count can equal one of another.
    let o = base();
    let s = String::from_utf8(canonical_order_message(&o).unwrap()).unwrap();
    assert_eq!(
        s,
        format!(
            "vega-order|SOL-PERP|buy|limit|150000000|0|none|none|0|2000000|GTC|00|cross|100000|0|42|0|0|{}|0|{}|7|2000000000",
            pk(1),
            pk(2)
        )
    );
    let digest = canonical_order_digest(&o).unwrap();
    assert_eq!(
        digest,
        [
            0xcd, 0x40, 0xe4, 0x41, 0xe7, 0x25, 0xcb, 0x6f, 0x6d, 0x9f, 0xb2, 0x39, 0xbd, 0xf5,
            0xf1, 0x23, 0xca, 0x56, 0x5d, 0x2c, 0x79, 0x54, 0xa4, 0x51, 0x02, 0x98, 0x1b, 0x5b,
            0x15, 0x21, 0xf4, 0x52,
        ]
    );
}

#[test]
fn digest_changes_with_every_field() {
    // property-like: mutate each field, digest must differ from base
    let d0 = canonical_order_message(&base()).unwrap();
    let muts: Vec<SignedOrder> = {
        let mut v = Vec::new();
        let mut o = base();
        o.market = "ETH-PERP".into();
        v.push(o);
        let mut o = base();
        o.side = SIDE_SELL;
        v.push(o);
        let mut o = base();
        o.otype = OTYPE_STOP_LIMIT;
        o.trigger_price = REF + 1;
        v.push(o);
        let mut o = base();
        o.limit_price += 1;
        v.push(o);
        let mut o = base();
        o.size += 1;
        v.push(o);
        let mut o = base();
        o.tif = TIF_IOC;
        v.push(o);
        let mut o = base();
        o.reduce_only = true;
        v.push(o);
        let mut o = base();
        o.post_only = true;
        v.push(o);
        let mut o = base();
        o.margin_mode = MARGIN_ISOLATED;
        v.push(o);
        let mut o = base();
        o.leverage_bps += 1;
        v.push(o);
        let mut o = base();
        o.initial_margin_bps = 500;
        v.push(o);
        let mut o = base();
        o.client_order_id += 1;
        v.push(o);
        let mut o = base();
        o.oco_group_id = 1;
        v.push(o);
        let mut o = base();
        o.trader = pk(9);
        v.push(o);
        let mut o = base();
        o.account_index = 1;
        v.push(o);
        let mut o = base();
        o.account_index = u16::MAX;
        v.push(o);
        let mut o = base();
        o.agent = pk(9);
        v.push(o);
        let mut o = base();
        o.nonce += 1;
        v.push(o);
        let mut o = base();
        o.expiry += 1;
        v.push(o);
        v
    };
    let mut seen = vec![d0.clone()];
    for m in &muts {
        let d = canonical_order_message(m).unwrap();
        assert_ne!(d, d0, "mutation not reflected in digest: {m:?}");
        assert!(!seen.contains(&d), "digest collision between mutations");
        seen.push(d);
    }
}

#[test]
fn flags_are_positionally_unambiguous() {
    // reduce_only=1,post_only=0 vs 0,1 must differ (fused "10" vs "01")
    let mut a = base();
    a.reduce_only = true;
    let mut b = base();
    b.post_only = true;
    assert_ne!(
        canonical_order_message(&a).unwrap(),
        canonical_order_message(&b).unwrap()
    );
}

#[test]
fn digest_rejects_invalid_enums() {
    let mut o = base();
    o.side = 9;
    assert!(canonical_order_message(&o).is_err());
    let mut o = base();
    o.otype = 9;
    assert!(canonical_order_message(&o).is_err());
    let mut o = base();
    o.tif = 9;
    assert!(canonical_order_message(&o).is_err());
    let mut o = base();
    o.margin_mode = 9;
    assert!(canonical_order_message(&o).is_err());
}

#[test]
fn negative_expiry_rejected_and_digest_still_deterministic() {
    let mut o = base();
    o.expiry = -5;
    bad(&o, OrderError::MissingExpiry); // MissingExpiry (must be > 0)
                                        // encoder is total for in-range enums even on weird values:
    let d1 = canonical_order_message(&o).unwrap();
    let d2 = canonical_order_message(&o).unwrap();
    assert_eq!(d1, d2);
    assert!(String::from_utf8(d1).unwrap().ends_with("|-5"));
}
