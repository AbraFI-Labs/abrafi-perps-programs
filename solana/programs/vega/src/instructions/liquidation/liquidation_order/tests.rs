use super::*;

fn code(r: Result<impl std::fmt::Debug>) -> u32 {
    match r {
        Err(Error::AnchorError(e)) => e.error_code_number,
        other => panic!("expected an Anchor error, got {other:?}"),
    }
}

fn le(e: LiquidationError) -> u32 {
    e.into()
}

/// The golden vector of `tests/fixtures/liquidation-order-parity.json`
/// (keys `[1; 32]` to `[6; 32]` in domain order). `parity_fixture.rs` reads
/// that file and `scripts/check-signing.test.ts` is its JavaScript half; the
/// vector is written out here so the layout tests below can pin each field's
/// bytes, and `golden_matches_the_shared_fixture` fails if the two drift.
fn golden() -> (LiquidationOrderDomain, LiquidationOrderFields) {
    let k = |b: u8| Pubkey::new_from_array([b; 32]);
    (
        LiquidationOrderDomain {
            program_id: k(1),
            vega_state: k(2),
            pool: k(3),
            liquidation_key: k(4),
            victim_trader_account: k(5),
            perp_market: k(6),
        },
        LiquidationOrderFields {
            event_seq: 0x1122_3344_5566_7788,
            market_index: 0x0203,
            side: 1,
            round_seq: 7,
            round_started_ts: 1_700_000_000,
            max_quantity: 5_000_000,
            worst_price: 108_000_000_000,
            expires_at: 1_700_000_060,
            order_id: 42,
        },
    )
}

const GOLDEN_DIGEST_HEX: &str = "f6d0365c4dfc0b942e8ebfeb8a72808140ff15a8355970cd8d57aa12b8e87535";
const GOLDEN_TAIL_HEX: &str = "8877665544332211030201070000000000000000f1536500000000404b4c000000000000384d25190000003cf15365000000002a00000000000000";

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[test]
fn preimage_layout_golden() {
    let (d, f) = golden();
    let p = preimage(&d, &f);
    assert_eq!(p.len(), 275);
    assert_eq!(&p[..23], b"vega-liquidation-order\0");
    assert_eq!(p[23], 1, "message version");
    for (i, at) in [24usize, 56, 88, 120, 152, 184].iter().enumerate() {
        assert_eq!(p[*at..*at + 32], [i as u8 + 1; 32], "key {i} at {at}");
    }
    assert_eq!(
        p[216..224],
        0x1122_3344_5566_7788u64.to_le_bytes(),
        "event_seq"
    );
    assert_eq!(p[224..226], [0x03, 0x02], "market_index");
    assert_eq!(p[226], 1, "side");
    assert_eq!(p[227..235], 7u64.to_le_bytes(), "round_seq");
    assert_eq!(
        p[235..243],
        1_700_000_000i64.to_le_bytes(),
        "round_started_ts"
    );
    assert_eq!(p[243..251], 5_000_000u64.to_le_bytes(), "max_quantity");
    assert_eq!(p[251..259], 108_000_000_000u64.to_le_bytes(), "worst_price");
    assert_eq!(p[259..267], 1_700_000_060i64.to_le_bytes(), "expires_at");
    assert_eq!(p[267..275], 42u64.to_le_bytes(), "order_id");
    assert_eq!(hex(&p[216..]), GOLDEN_TAIL_HEX);
}

#[test]
fn digest_golden() {
    let (d, f) = golden();
    assert_eq!(hex(&digest(&d, &f)), GOLDEN_DIGEST_HEX);
}

#[test]
fn golden_matches_the_shared_fixture() {
    let fixture = include_str!("../../../../../../tests/fixtures/liquidation-order-parity.json");
    let (d, f) = golden();
    for (name, value) in [
        ("preimageHex", hex(&preimage(&d, &f))),
        ("digestHex", hex(&digest(&d, &f))),
    ] {
        assert!(
            fixture.contains(&format!("\"{name}\": \"{value}\"")),
            "{name} differs from the shared fixture"
        );
    }
}

#[test]
fn every_field_changes_the_digest() {
    let (d, f) = golden();
    let base = digest(&d, &f);
    let other = Pubkey::new_unique();
    let domains = [
        LiquidationOrderDomain {
            program_id: other,
            ..d
        },
        LiquidationOrderDomain {
            vega_state: other,
            ..d
        },
        LiquidationOrderDomain { pool: other, ..d },
        LiquidationOrderDomain {
            liquidation_key: other,
            ..d
        },
        LiquidationOrderDomain {
            victim_trader_account: other,
            ..d
        },
        LiquidationOrderDomain {
            perp_market: other,
            ..d
        },
    ];
    for (i, x) in domains.iter().enumerate() {
        assert_ne!(digest(x, &f), base, "domain key {i}");
    }
    let fields = [
        LiquidationOrderFields {
            event_seq: f.event_seq + 1,
            ..f
        },
        LiquidationOrderFields {
            market_index: f.market_index + 1,
            ..f
        },
        LiquidationOrderFields { side: 0, ..f },
        LiquidationOrderFields {
            round_seq: f.round_seq + 1,
            ..f
        },
        LiquidationOrderFields {
            round_started_ts: f.round_started_ts + 1,
            ..f
        },
        LiquidationOrderFields {
            max_quantity: f.max_quantity + 1,
            ..f
        },
        LiquidationOrderFields {
            worst_price: f.worst_price + 1,
            ..f
        },
        LiquidationOrderFields {
            expires_at: f.expires_at + 1,
            ..f
        },
        LiquidationOrderFields {
            order_id: f.order_id + 1,
            ..f
        },
    ];
    for (i, x) in fields.iter().enumerate() {
        assert_ne!(digest(&d, x), base, "field {i}");
    }
}

#[test]
fn wire_is_59_bytes() {
    let (_, f) = golden();
    let wire = f.try_to_vec().unwrap();
    assert_eq!(wire.len(), LiquidationOrderFields::WIRE_LEN);
    assert_eq!(wire.len(), 59);
    // The wire is the preimage's field tail: the same order and widths.
    let (d, _) = golden();
    assert_eq!(wire[..], preimage(&d, &f)[216..]);
}

#[test]
fn field_checks_each_code() {
    let (_, f) = golden();
    check_target(&f, f.event_seq, f.market_index, Some(f.side)).unwrap();
    check_target(&f, f.event_seq, f.market_index, None).unwrap();
    assert_eq!(
        code(check_target(
            &f,
            f.event_seq + 1,
            f.market_index,
            Some(f.side)
        )),
        le(LiquidationError::LiquidationOrderWrongEvent)
    );
    assert_eq!(
        code(check_target(
            &f,
            f.event_seq,
            f.market_index + 1,
            Some(f.side)
        )),
        le(LiquidationError::LiquidationOrderWrongMarket)
    );
    assert_eq!(
        code(check_target(&f, f.event_seq, f.market_index, Some(0))),
        le(LiquidationError::LiquidationOrderWrongMarket)
    );
    // The event is checked first.
    assert_eq!(
        code(check_target(&f, 0, 0, Some(0))),
        le(LiquidationError::LiquidationOrderWrongEvent)
    );

    let now = f.expires_at - 1;
    check_round(&f, f.round_seq, f.round_started_ts, now).unwrap();
    assert_eq!(
        code(check_round(&f, f.round_seq + 1, f.round_started_ts, now)),
        le(LiquidationError::LiquidationOrderWrongRound)
    );
    assert_eq!(
        code(check_round(&f, f.round_seq, f.round_started_ts - 1, now)),
        le(LiquidationError::LiquidationOrderWrongRound)
    );
    // Valid while `now < expires_at`: the second before, not at it.
    assert_eq!(
        code(check_round(
            &f,
            f.round_seq,
            f.round_started_ts,
            f.expires_at
        )),
        le(LiquidationError::LiquidationOrderExpired)
    );
    assert_eq!(
        code(check_round(
            &f,
            f.round_seq,
            f.round_started_ts,
            f.expires_at + 1
        )),
        le(LiquidationError::LiquidationOrderExpired)
    );
    // The round is checked before the expiry.
    assert_eq!(
        code(check_round(&f, 0, 0, i64::MAX)),
        le(LiquidationError::LiquidationOrderWrongRound)
    );
}

#[test]
fn replay_rule_table() {
    let (_, g) = golden();
    let f = |id: u64, max: u64| LiquidationOrderFields {
        order_id: id,
        max_quantity: max,
        ..g
    };
    let superseded = le(LiquidationError::LiquidationOrderSuperseded);
    let replay = le(LiquidationError::LiquidationOrderReplay);
    let overfill = le(LiquidationError::LiquidationOrderOverfill);
    // A first order on a fresh entry.
    assert_eq!(apply_order_fill((0, 0), &f(1, 10), 0, 4).unwrap(), (1, 4));
    // order_id 0 never fills, not even on a fresh entry.
    assert_eq!(code(apply_order_fill((0, 0), &f(0, 10), 0, 4)), superseded);
    // The same id continues from its stored size.
    assert_eq!(apply_order_fill((1, 4), &f(1, 10), 4, 6).unwrap(), (1, 10));
    assert_eq!(code(apply_order_fill((1, 4), &f(1, 10), 0, 1)), replay);
    assert_eq!(code(apply_order_fill((1, 4), &f(1, 10), 5, 1)), replay);
    // Exactly the max, then one more.
    assert_eq!(code(apply_order_fill((1, 10), &f(1, 10), 10, 1)), overfill);
    // A newer id restarts at 0.
    assert_eq!(apply_order_fill((1, 10), &f(2, 3), 0, 3).unwrap(), (2, 3));
    assert_eq!(code(apply_order_fill((1, 10), &f(2, 3), 10, 1)), replay);
    assert_eq!(code(apply_order_fill((1, 10), &f(2, 3), 0, 4)), overfill);
    // An older id is superseded whatever its prior.
    assert_eq!(code(apply_order_fill((2, 3), &f(1, 10), 10, 0)), superseded);
    assert_eq!(code(apply_order_fill((2, 3), &f(1, 10), 0, 1)), superseded);
    // Superseded before replay, replay before overfill.
    assert_eq!(code(apply_order_fill((5, 0), &f(4, 0), 9, 9)), superseded);
    assert_eq!(code(apply_order_fill((5, 0), &f(5, 0), 9, 9)), replay);
}

#[test]
fn order_filled_checked_add_at_max() {
    let (_, g) = golden();
    let f = LiquidationOrderFields {
        order_id: 1,
        max_quantity: u64::MAX,
        ..g
    };
    assert_eq!(
        apply_order_fill((1, u64::MAX - 1), &f, u64::MAX - 1, 1).unwrap(),
        (1, u64::MAX)
    );
    assert_eq!(
        code(apply_order_fill((1, u64::MAX), &f, u64::MAX, 1)),
        le(LiquidationError::LiquidationOrderOverfill)
    );
}

/// Random (order id, prior, quantity) sequences against the rule, with a
/// model of the stored pair: no accepted fill ever leaves `filled` above
/// its order's `max_quantity`, and no stale prior or older id is accepted.
#[test]
fn replay_rule_property() {
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..200 {
        let mut stored = (0u64, 0u64);
        let mut max_of: std::collections::HashMap<u64, u64> = Default::default();
        for _ in 0..300 {
            let id = match next() % 5 {
                0 => stored.0.saturating_sub(1),
                1 | 2 => stored.0,
                3 => stored.0 + 1,
                _ => stored.0 + 2,
            };
            let id = if next() % 20 == 0 { 0 } else { id };
            let max = *max_of.entry(id).or_insert(next() % 12);
            let prior = match next() % 4 {
                0 => next() % 12,
                _ if id == stored.0 => stored.1,
                _ => 0,
            };
            let q = next() % 6;
            let f = LiquidationOrderFields {
                order_id: id,
                max_quantity: max,
                ..Default::default()
            };
            match apply_order_fill(stored, &f, prior, q) {
                Ok((new_id, filled)) => {
                    assert!(id != 0 && id >= stored.0, "older or zero id accepted");
                    let expected = if id == stored.0 { stored.1 } else { 0 };
                    assert_eq!(prior, expected, "stale prior accepted");
                    assert!(filled <= max, "filled {filled} above max {max}");
                    assert_eq!((new_id, filled), (id, prior + q));
                    stored = (new_id, filled);
                }
                Err(_) => {}
            }
            assert!(stored.1 <= *max_of.get(&stored.0).unwrap_or(&0) || stored.0 == 0);
        }
    }
}

#[test]
fn worst_price_boundaries_both_sides() {
    let bound = le(LiquidationError::LiquidationOrderPriceBound);
    // A long victim sells: at or above the worst price.
    check_worst_price(VictimSide::Long, 100, 100).unwrap();
    check_worst_price(VictimSide::Long, 101, 100).unwrap();
    assert_eq!(code(check_worst_price(VictimSide::Long, 99, 100)), bound);
    // A short victim buys: at or below.
    check_worst_price(VictimSide::Short, 100, 100).unwrap();
    check_worst_price(VictimSide::Short, 99, 100).unwrap();
    assert_eq!(code(check_worst_price(VictimSide::Short, 101, 100)), bound);
    // The open ends never refuse.
    check_worst_price(VictimSide::Long, 1, 0).unwrap();
    check_worst_price(VictimSide::Short, u64::MAX, u64::MAX).unwrap();
}

#[test]
fn domain_tag_differs_from_every_other_domain() {
    let tag: &[u8] = LIQUIDATION_ORDER_DOMAIN;
    for other in [&b"vega-funded-order\0"[..], &b"vega-order"[..]] {
        assert!(!tag.starts_with(other) && !other.starts_with(tag));
    }
}
