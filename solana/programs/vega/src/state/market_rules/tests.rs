use super::*;
use crate::instructions::admin::clearing_funding_rate_cap as cap;

/// Every rules refusal carries `InvalidMarketRules`.
fn invalid<T: std::fmt::Debug>(r: Result<T>) -> bool {
    match r {
        Err(Error::AnchorError(e)) => {
            e.error_code_number == u32::from(MarketRulesError::InvalidMarketRules)
        }
        Ok(v) => panic!("accepted {v:?}"),
        Err(other) => panic!("{other:?}"),
    }
}

fn rules() -> MarketRules {
    let mut designated = [DesignatedMaker::default(); MAX_DESIGNATED_MAKERS];
    designated[0] = DesignatedMaker {
        trader_account: Pubkey::new_from_array([7; 32]),
        allocation_notional: 5_000_000_000_000,
    };
    designated[1] = DesignatedMaker {
        trader_account: Pubkey::new_from_array([8; 32]),
        allocation_notional: 0,
    };
    MarketRules {
        status: MarketStatus::ReduceOnly,
        status_changed_ts: -5,
        tick: 2_000_000,
        min_notional: 10_000_000,
        customer_cap_bps: 2_000,
        max_fill_deviation_bps: 500,
        max_ioc_lifetime_secs: 60,
        dmm_maker_fee_ppm: -50,
        revision: 3,
        fee_revision: u64::MAX,
        designated_count: 2,
        designated,
        mm_window_base_bps: 0x0102,
        mm_window_start_ts: -0x0304_0506,
    }
}

/// A full-length market whose prefix is a real `PerpMarket` encoding.
fn market() -> Vec<u8> {
    let mut m = PerpMarket::deserialize(&mut vec![0u8; PerpMarket::LEN].as_slice()).unwrap();
    m.market_index = 3;
    let mut data = Vec::new();
    m.try_serialize(&mut data).unwrap();
    assert_eq!(data.len(), cap::PREFIX_LEN);
    data.resize(PerpMarket::LEN, 0);
    data
}

#[test]
fn layout_lengths() {
    assert_eq!(PerpMarket::LEN, 582);
    assert_eq!(cap::PREFIX_LEN, 294);
    assert_eq!(cap::CAP_REGION, 294..326);
    assert_eq!(RULES_OFFSET, 326);
    assert_eq!(MM_WINDOW_AT, 213);
    assert_eq!(RESERVED_AT, 223);
}

#[test]
fn round_trip_and_field_offsets() {
    let r = rules();
    let bytes = r.encode().unwrap();
    assert_eq!(MarketRules::decode(&bytes), Some(r));
    assert_eq!(bytes[0], 1);
    assert_eq!(bytes[1], 1);
    assert_eq!(&bytes[2..10], &(-5i64).to_le_bytes());
    assert_eq!(&bytes[10..18], &2_000_000u64.to_le_bytes());
    assert_eq!(&bytes[18..26], &10_000_000u64.to_le_bytes());
    assert_eq!(&bytes[26..28], &2_000u16.to_le_bytes());
    assert_eq!(&bytes[28..30], &500u16.to_le_bytes());
    assert_eq!(&bytes[30..34], &60u32.to_le_bytes());
    assert_eq!(&bytes[34..36], &(-50i16).to_le_bytes());
    assert_eq!(&bytes[36..44], &3u64.to_le_bytes());
    assert_eq!(&bytes[44..52], &u64::MAX.to_le_bytes());
    assert_eq!(bytes[52], 2);
    assert_eq!(&bytes[53..85], &[7; 32]);
    assert_eq!(&bytes[85..93], &5_000_000_000_000u64.to_le_bytes());
    assert_eq!(&bytes[93..125], &[8; 32]);
    assert!(bytes[133..213].iter().all(|b| *b == 0));
    // The raise window follows the designated makers.
    assert_eq!(&bytes[213..215], &0x0102u16.to_le_bytes());
    assert_eq!(&bytes[215..223], &(-0x0304_0506i64).to_le_bytes());
    assert!(bytes[223..].iter().all(|b| *b == 0));
    for status in [MarketStatus::Active, MarketStatus::Halted] {
        let r = MarketRules { status, ..rules() };
        assert_eq!(MarketRules::decode(&r.encode().unwrap()), Some(r));
    }
}

#[test]
fn tick_series() {
    for t in [
        1u64,
        2,
        5,
        10,
        20,
        50,
        100,
        2_000_000,
        5_000_000_000,
        10_000_000_000_000_000_000,
    ] {
        assert!(is_tick_series(t), "{t}");
    }
    for t in [
        0u64,
        3,
        4,
        6,
        7,
        9,
        11,
        15,
        25,
        30,
        250,
        1_000_001,
        u64::MAX,
    ] {
        assert!(!is_tick_series(t), "{t}");
    }
}

#[test]
fn every_invalid_field_is_refused_by_encode_and_decode() {
    let other = Pubkey::new_from_array([9; 32]);
    let cases: Vec<(&str, MarketRules)> = vec![
        ("tick zero", MarketRules { tick: 0, ..rules() }),
        ("tick off series", MarketRules { tick: 3, ..rules() }),
        (
            "tick above max",
            MarketRules {
                tick: 2_000_000_000,
                ..rules()
            },
        ),
        (
            "min notional zero",
            MarketRules {
                min_notional: 0,
                ..rules()
            },
        ),
        (
            "min notional above max",
            MarketRules {
                min_notional: MAX_MIN_NOTIONAL + 1,
                ..rules()
            },
        ),
        (
            "customer cap",
            MarketRules {
                customer_cap_bps: 10_001,
                ..rules()
            },
        ),
        (
            "deviation zero",
            MarketRules {
                max_fill_deviation_bps: 0,
                ..rules()
            },
        ),
        (
            "deviation",
            MarketRules {
                max_fill_deviation_bps: 10_001,
                ..rules()
            },
        ),
        (
            "ioc zero",
            MarketRules {
                max_ioc_lifetime_secs: 0,
                ..rules()
            },
        ),
        (
            "ioc",
            MarketRules {
                max_ioc_lifetime_secs: 3_601,
                ..rules()
            },
        ),
        (
            "count",
            MarketRules {
                designated_count: 5,
                ..rules()
            },
        ),
        (
            "count below entries",
            MarketRules {
                designated_count: 1,
                ..rules()
            },
        ),
        ("default key", {
            let mut r = rules();
            r.designated[1].trader_account = Pubkey::default();
            r
        }),
        ("duplicate key", {
            let mut r = rules();
            r.designated[1].trader_account = r.designated[0].trader_account;
            r
        }),
        ("unused entry not zero", {
            let mut r = rules();
            r.designated[3].allocation_notional = 1;
            r
        }),
        ("unused key not zero", {
            let mut r = rules();
            r.designated[2].trader_account = other;
            r
        }),
    ];
    for (name, bad) in cases {
        assert!(invalid(bad.encode()), "{name}");
        // Write the same bytes past the encoder to check the decoder alone.
        let mut bytes = rules().encode().unwrap();
        bytes[1] = bad.status as u8;
        bytes[10..18].copy_from_slice(&bad.tick.to_le_bytes());
        bytes[18..26].copy_from_slice(&bad.min_notional.to_le_bytes());
        bytes[26..28].copy_from_slice(&bad.customer_cap_bps.to_le_bytes());
        bytes[28..30].copy_from_slice(&bad.max_fill_deviation_bps.to_le_bytes());
        bytes[30..34].copy_from_slice(&bad.max_ioc_lifetime_secs.to_le_bytes());
        bytes[52] = bad.designated_count;
        for (i, d) in bad.designated.iter().enumerate() {
            let at = 53 + i * 40;
            bytes[at..at + 32].copy_from_slice(d.trader_account.as_ref());
            bytes[at + 32..at + 40].copy_from_slice(&d.allocation_notional.to_le_bytes());
        }
        assert_eq!(MarketRules::decode(&bytes), None, "{name}");
        assert!(!region_ok(&bytes), "{name}");
    }
    // Header and reserved bytes.
    let good = rules().encode().unwrap();
    for (name, at, value) in [
        ("version 0", 0usize, 0u8),
        ("version 2", 0, 2),
        ("status 3", 1, 3),
        ("status 255", 1, 255),
        ("reserved first", RESERVED_AT, 1),
        ("reserved last", RULES_LEN - 1, 1),
    ] {
        let mut bytes = good;
        bytes[at] = value;
        assert_eq!(MarketRules::decode(&bytes), None, "{name}");
        assert!(!region_ok(&bytes), "{name}");
    }
    // Wrong lengths.
    assert_eq!(MarketRules::decode(&good[..RULES_LEN - 1]), None);
    assert_eq!(MarketRules::decode(&[good.as_slice(), &[0]].concat()), None);
    assert!(!region_ok(&[0u8; RULES_LEN - 1]));
}

#[test]
fn unwritten_region_is_structurally_valid_but_has_no_rules() {
    assert!(region_ok(&[0u8; RULES_LEN]));
    assert_eq!(MarketRules::decode(&[0u8; RULES_LEN]), None);
    let data = market();
    assert!(cap::market_wire(&data).is_some());
    assert!(invalid(read_rules(&data)));
}

#[test]
fn read_and_write_rules_touch_only_the_rules_region() {
    let mut data = market();
    // A written cap region must survive a rules write byte for byte.
    data[cap::PREFIX_LEN] = 1;
    data[cap::PREFIX_LEN + 1..cap::PREFIX_LEN + 9].copy_from_slice(&400u64.to_le_bytes());
    data[cap::PREFIX_LEN + 9..cap::PREFIX_LEN + 17].copy_from_slice(&2u64.to_le_bytes());
    let before = data.clone();
    write_rules(&mut data, &rules()).unwrap();
    assert_eq!(data[..RULES_OFFSET], before[..RULES_OFFSET]);
    assert_eq!(read_rules(&data).unwrap(), rules());
    let wire = cap::market_wire(&data).unwrap();
    assert_eq!(wire.revision(), 2);
    assert_eq!(wire.millionths, 40_000);

    // Invalid rules are never written.
    let mut copy = data.clone();
    assert!(invalid(write_rules(
        &mut copy,
        &MarketRules { tick: 3, ..rules() }
    )));
    assert_eq!(copy, data);
    // Compact, foreign-length or foreign-type data has no rules.
    assert!(invalid(read_rules(&data[..cap::PREFIX_LEN])));
    assert!(invalid(read_rules(&[data.as_slice(), &[0]].concat())));
    let mut foreign = data.clone();
    foreign[0] ^= 1;
    assert!(invalid(read_rules(&foreign)));
    assert!(invalid(write_rules(
        &mut data[..cap::PREFIX_LEN].to_vec(),
        &rules()
    )));
}

#[test]
fn market_wire_requires_both_regions() {
    let mut data = market();
    write_rules(&mut data, &rules()).unwrap();
    assert!(cap::market_wire(&data).is_some());
    // A bad rules region refuses the whole market, whatever the cap region.
    let mut bad_rules = data.clone();
    bad_rules[RULES_OFFSET] = 2;
    assert!(cap::market_wire(&bad_rules).is_none());
    let mut bad_reserved = data.clone();
    bad_reserved[PerpMarket::LEN - 1] = 1;
    assert!(cap::market_wire(&bad_reserved).is_none());
    // A bad cap region refuses it too, whatever the rules region.
    let mut bad_cap = data.clone();
    bad_cap[cap::PREFIX_LEN] = 2;
    assert!(cap::market_wire(&bad_cap).is_none());
    // Garbage in either region.
    for at in [cap::PREFIX_LEN + 20, RULES_OFFSET + 1, RULES_OFFSET + 250] {
        let mut garbage = data.clone();
        garbage[at] = 0xff;
        assert!(cap::market_wire(&garbage).is_none(), "{at}");
    }
    // The compact prefix stays readable; every other length is refused.
    assert!(cap::market_wire(&data[..cap::PREFIX_LEN]).is_some());
    for len in [
        cap::PREFIX_LEN - 1,
        cap::PREFIX_LEN + 1,
        RULES_OFFSET,
        PerpMarket::LEN - 1,
        PerpMarket::LEN + 1,
    ] {
        let mut d = data.clone();
        d.resize(len, 0);
        assert!(cap::market_wire(&d).is_none(), "{len}");
    }
}

#[test]
fn designated_maker_lookup_uses_only_listed_entries() {
    let r = rules();
    assert_eq!(
        r.designated_maker(&Pubkey::new_from_array([7; 32]))
            .map(|d| d.allocation_notional),
        Some(5_000_000_000_000)
    );
    assert!(r
        .designated_maker(&Pubkey::new_from_array([8; 32]))
        .is_some());
    assert!(r
        .designated_maker(&Pubkey::new_from_array([9; 32]))
        .is_none());
    assert!(r.designated_maker(&Pubkey::default()).is_none());
}

#[test]
fn status_order_is_strictness() {
    assert!(MarketStatus::Active < MarketStatus::ReduceOnly);
    assert!(MarketStatus::ReduceOnly < MarketStatus::Halted);
    for b in 0..=2u8 {
        assert_eq!(MarketStatus::from_u8(b).map(|s| s as u8), Some(b));
    }
    assert_eq!(MarketStatus::from_u8(3), None);
}

#[test]
fn cap_region_write_keeps_the_rules_region() {
    let mut data = market();
    write_rules(&mut data, &rules()).unwrap();
    let before = data.clone();
    let mut next = [0u8; cap::PAD_LEN];
    next[0] = 1;
    next[1..9].copy_from_slice(&6u64.to_le_bytes());
    next[9..17].copy_from_slice(&1u64.to_le_bytes());
    cap::write_cap_region(&mut data, &next);
    assert_eq!(data[..cap::PREFIX_LEN], before[..cap::PREFIX_LEN]);
    assert_eq!(data[cap::CAP_REGION], next);
    assert_eq!(data[RULES_OFFSET..], before[RULES_OFFSET..]);
    assert_eq!(read_rules(&data).unwrap(), rules());
}

mod fill_rules {
    use super::*;
    use crate::instructions::settlement::auth::order::{SIDE_BUY, SIDE_SELL};

    const USD: u64 = 1_000_000;
    /// $1 tick, 0.01 lot, $10 minimum.
    const LOT: u64 = 10_000;

    fn grid() -> MarketRules {
        MarketRules {
            tick: USD,
            min_notional: 10 * USD,
            ..rules()
        }
    }

    fn party(side: u8, size: u64, reduce_only: bool, position: i128) -> PartyOrder {
        PartyOrder {
            side,
            size,
            limit_price: 100 * USD,
            limit_execution: true,
            reduce_only,
            position,
        }
    }

    #[track_caller]
    fn refused(r: Result<()>, e: MarketRulesError) {
        match r {
            Err(Error::AnchorError(a)) => {
                assert_eq!(a.error_code_number, u32::from(e), "{}", a.error_name)
            }
            other => panic!("expected {e:?}, got {other:?}"),
        }
    }

    fn admit(price: u64, size: u64, maker: PartyOrder, taker: PartyOrder) -> Result<()> {
        grid().admit_fill(LOT, price, size, [&maker, &taker])
    }

    /// A $10 fill of 0.1 (on the lot) at $100 between two $10 orders is
    /// admitted: exactly the minimum.
    #[test]
    fn an_on_grid_fill_is_admitted() {
        let (m, t) = (
            party(SIDE_SELL, 100_000, false, 0),
            party(SIDE_BUY, 100_000, false, 0),
        );
        admit(100 * USD, 100_000, m, t).unwrap();
        // One tick lower the same orders are $9.90, below the minimum.
        refused(
            admit(99 * USD, 100_000, m, t),
            MarketRulesError::BelowMinimumNotional,
        );
    }

    /// An off-tick fill price, or an off-tick limit of a limit-style order,
    /// is refused; a market-type order's worst price may be off the grid.
    #[test]
    fn tick_binds_fill_prices_and_limits_only() {
        let (m, t) = (
            party(SIDE_SELL, 100_000, false, 0),
            party(SIDE_BUY, 100_000, false, 0),
        );
        refused(
            admit(100 * USD + 1, 100_000, m, t),
            MarketRulesError::OffTickPrice,
        );
        let off = PartyOrder {
            limit_price: 100 * USD + 500_000,
            ..t
        };
        refused(
            admit(100 * USD, 100_000, m, off),
            MarketRulesError::OffTickPrice,
        );
        let worst = PartyOrder {
            limit_execution: false,
            ..off
        };
        admit(100 * USD, 100_000, m, worst).unwrap();
    }

    /// A fill or a non-reduce-only signed size off the lot is refused.
    #[test]
    fn lot_binds_fills_and_opening_orders() {
        let (m, t) = (
            party(SIDE_SELL, 200_000, false, 0),
            party(SIDE_BUY, 200_000, false, 0),
        );
        refused(
            admit(100 * USD, 100_001, m, t),
            MarketRulesError::OffLotSize,
        );
        let odd = PartyOrder { size: 200_001, ..t };
        refused(
            admit(100 * USD, 100_000, m, odd),
            MarketRulesError::OffLotSize,
        );
        // A reduce-only order may sign an off-lot size (a close of an
        // off-lot position), filling in lots.
        let close = party(SIDE_BUY, 150_005, true, -150_005);
        admit(100 * USD, 100_000, m, close).unwrap();
    }

    /// A $9 entry is refused; the minimum is the signed size at the fill price.
    #[test]
    fn minimum_binds_each_order() {
        let (m, t) = (
            party(SIDE_SELL, 100_000, false, 0),
            party(SIDE_BUY, 90_000, false, 0),
        );
        refused(
            admit(100 * USD, 90_000, m, t),
            MarketRulesError::BelowMinimumNotional,
        );
        // A $10 order may fill in a smaller lot.
        let big = PartyOrder { size: 100_000, ..t };
        admit(100 * USD, LOT, m, big).unwrap();
    }

    /// A reduce-only order that leaves its party exactly flat may be off the
    /// lot and below the minimum, and so may the counterparty's fill.
    #[test]
    fn a_dust_close_is_exempt() {
        let m = party(SIDE_SELL, 100_000, false, 0);
        let long_close = party(SIDE_SELL, 90_005, true, 90_005);
        let buyer = party(SIDE_BUY, 100_000, false, 0);
        admit(100 * USD, 90_005, buyer, long_close).unwrap();
        let short_close = party(SIDE_BUY, 5, true, -5);
        admit(100 * USD, 5, m, short_close).unwrap();
        assert!(short_close.dust_close(5) && !short_close.dust_close(4));
    }

    /// A partial reduction, or a full close by an order that is not
    /// reduce-only, is never exempt.
    #[test]
    fn partial_reductions_and_plain_closes_are_not_dust() {
        let buyer = party(SIDE_BUY, 100_000, false, 0);
        let partial = party(SIDE_SELL, 90_005, true, 180_010);
        refused(
            admit(100 * USD, 90_005, buyer, partial),
            MarketRulesError::OffLotSize,
        );
        let small = party(SIDE_SELL, 50_000, true, 100_000);
        refused(
            admit(100 * USD, 50_000, buyer, small),
            MarketRulesError::BelowMinimumNotional,
        );
        let plain = party(SIDE_SELL, 90_000, false, 90_000);
        assert!(!plain.dust_close(90_000));
        refused(
            admit(100 * USD, 90_000, buyer, plain),
            MarketRulesError::BelowMinimumNotional,
        );
        // Wrong direction: a reduce-only buy against a long is not a close.
        let wrong = party(SIDE_BUY, 5, true, 5);
        assert!(!wrong.dust_close(5));
    }

    /// A reduce-only order counts only up to the position it closes: a $10
    /// reduce-only signature on a $9 position cannot reduce it by a $5 lot,
    /// though it can close all of it.
    #[test]
    fn a_reduce_only_minimum_counts_only_the_position() {
        let buyer = party(SIDE_BUY, 100_000, false, 0);
        let oversized = party(SIDE_SELL, 100_000, true, 90_000);
        refused(
            admit(100 * USD, 50_000, buyer, oversized),
            MarketRulesError::BelowMinimumNotional,
        );
        admit(100 * USD, 90_000, buyer, oversized).unwrap();
        // On a $20 position the same signature reduces in lots as before.
        let larger = PartyOrder {
            position: 200_000,
            ..oversized
        };
        admit(100 * USD, 50_000, buyer, larger).unwrap();
    }

    /// The tick is checked before the lot and the lot before the minimum.
    #[test]
    fn check_order() {
        let (m, t) = (party(SIDE_SELL, 1, false, 0), party(SIDE_BUY, 1, false, 0));
        refused(
            admit(100 * USD + 1, 1, m, t),
            MarketRulesError::OffTickPrice,
        );
        refused(admit(100 * USD, 1, m, t), MarketRulesError::OffLotSize);
    }

    /// A zero lot is never a valid grid.
    #[test]
    fn a_zero_lot_is_refused() {
        let (m, t) = (
            party(SIDE_SELL, 100_000, false, 0),
            party(SIDE_BUY, 100_000, false, 0),
        );
        refused(
            grid().admit_fill(0, 100 * USD, 100_000, [&m, &t]),
            MarketRulesError::InvalidMarketRules,
        );
    }

    /// The per-account cap: a designated maker's allocation, else the
    /// customer share of the side cap rounded down, or none when off.
    #[test]
    fn account_cap_resolution() {
        let r = rules();
        let dmm = Pubkey::new_from_array([7; 32]);
        let no_allocation = Pubkey::new_from_array([8; 32]);
        let customer = Pubkey::new_unique();
        assert_eq!(r.account_cap(1_000_009, &dmm), Some(5_000_000_000_000));
        assert_eq!(r.account_cap(1_000_009, &no_allocation), Some(200_001));
        assert_eq!(r.account_cap(1_000_009, &customer), Some(200_001));
        assert_eq!(r.account_cap(u64::MAX, &customer), Some(u64::MAX / 5));
        let off = MarketRules {
            customer_cap_bps: 0,
            ..r
        };
        assert_eq!(off.account_cap(1_000_000, &customer), None);
        assert_eq!(off.account_cap(1_000_000, &dmm), Some(5_000_000_000_000));
        let all = MarketRules {
            customer_cap_bps: 10_000,
            ..r
        };
        assert_eq!(all.account_cap(u64::MAX, &customer), Some(u64::MAX));
    }
}
