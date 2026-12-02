use super::*;
use anchor_lang::{AccountDeserialize, AccountSerialize, Discriminator};

/// An all-zero account of type `T`, as a freshly allocated PDA reads.
fn zeroed<T: AccountDeserialize + Discriminator>(len: usize) -> T {
    let mut data = vec![0u8; len];
    data[..8].copy_from_slice(T::DISCRIMINATOR);
    T::try_deserialize(&mut data.as_slice()).unwrap()
}

fn serialized<T: AccountSerialize>(value: &T) -> Vec<u8> {
    let mut out = Vec::new();
    value.try_serialize(&mut out).unwrap();
    out
}

/// The record's layout: identity and the cumulative fill keep their
/// offsets; the run fields take the reserved bytes and the per-slice fields
/// they replace; the run's ordinal is appended (version 3).
#[test]
fn strategy_fill_layout() {
    assert_eq!(StrategyFill::LEN, 310);
    assert_eq!((STRATEGY_FILL_VERSION, STRATEGY_FILL_RESERVED), (3, 4));
    let mut f = zeroed::<StrategyFill>(StrategyFill::LEN);
    f.order_total = 0x11;
    f.cumulative_filled = 0x12;
    f.copied_through = 0x13;
    f.run_position_before = -0x14;
    f.run_equity_before = 0x15;
    f.run_notional = 0x16;
    f.run_first_ts = 0x17;
    f.run_first_slot = 0x18;
    f.fill_count = 0x19;
    f.maker_filled = 0x1a;
    f.taker_filled = 0x1b;
    f.first_slot = 0x1c;
    f.last_slot = 0x1d;
    f.status = StrategyFillStatus::Filled;
    f.bump = 0x1e;
    f.run_blocked_quantity = 0x1f;
    f.unrecorded_quantity = 0x20;
    f.first_prior_filled = 0x21;
    f.run_exit_held_quantity = 0x22;
    f.run_ordinal = 0x23;
    let b = serialized(&f);
    assert_eq!(b.len(), StrategyFill::LEN);
    let u64_at = |at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
    let i128_at = |at: usize| i128::from_le_bytes(b[at..at + 16].try_into().unwrap());
    assert_eq!((u64_at(140), u64_at(148), u64_at(156)), (0x11, 0x12, 0x13));
    assert_eq!((i128_at(164), i128_at(180)), (-0x14, 0x15));
    assert_eq!(u128::from_le_bytes(b[196..212].try_into().unwrap()), 0x16);
    assert_eq!((u64_at(212), u64_at(220)), (0x17, 0x18));
    assert_eq!(u32::from_le_bytes(b[228..232].try_into().unwrap()), 0x19);
    assert_eq!((u64_at(232), u64_at(240)), (0x1a, 0x1b));
    assert_eq!((u64_at(248), u64_at(256)), (0x1c, 0x1d));
    assert_eq!((b[264], b[265]), (1, 0x1e));
    // Fill-time eligibility and order progress, taken from the reserved
    // bytes after `bump`.
    assert_eq!((u64_at(266), u64_at(274), u64_at(282)), (0x1f, 0x20, 0x21));
    // The held part of the run, from the same reserved bytes.
    assert_eq!(u64_at(290), 0x22);
    assert!(b[298..302].iter().all(|x| *x == 0));
    // The run's ordinal, appended after the reserved bytes.
    assert_eq!(u64_at(302), 0x23);
    assert_eq!(f.run_quantity(), 0, "never below zero");
    assert_eq!(f.copyable_run_quantity(), 0, "never below zero");
    f.copied_through = 0x10;
    f.run_blocked_quantity = 1;
    assert_eq!((f.run_quantity(), f.copyable_run_quantity()), (2, 1));
    f.run_blocked_quantity = 3;
    assert_eq!(f.copyable_run_quantity(), 0, "never below zero");
}

fn code<T: std::fmt::Debug>(r: Result<T>) -> u32 {
    match r.expect_err("must refuse") {
        anchor_lang::error::Error::AnchorError(e) => e.error_code_number,
        other => panic!("unexpected error: {other:?}"),
    }
}

const OUT_OF_ORDER: u32 = 9541;
const TABLE_FULL: u32 = 9542;
const SUPERSEDED: u32 = 9543;

/// The strategy's layout: every field up to `reserved` keeps its offset; the
/// run table is appended (version 2): `high`, then eight entries of market
/// index, started and opened.
#[test]
fn strategy_layout_with_the_run_table() {
    assert_eq!(
        u32::from(crate::errors::CopyError::RunOutOfOrder),
        OUT_OF_ORDER
    );
    assert_eq!(
        u32::from(crate::errors::CopyError::RunTableFull),
        TABLE_FULL
    );
    assert_eq!(
        u32::from(crate::errors::CopyError::RunSuperseded),
        SUPERSEDED
    );
    assert_eq!((STRATEGY_VERSION, STRATEGY_RESERVED), (2, 64));
    assert_eq!((RunOrderEntry::SIZE, RunTable::SIZE), (18, 152));
    assert_eq!(Strategy::LEN, 348);
    let mut s = zeroed::<Strategy>(Strategy::LEN);
    s.updated_slot = 0x11;
    s.runs.high = 0x12;
    s.runs.entries[0] = RunOrderEntry {
        market_index: 0x0304,
        started: 0x13,
        opened: 0x14,
    };
    s.runs.entries[7].opened = 0x15;
    let b = serialized(&s);
    assert_eq!(b.len(), Strategy::LEN);
    let u64_at = |at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
    assert_eq!(u64_at(124), 0x11, "updated_slot keeps its offset");
    assert!(b[132..196].iter().all(|x| *x == 0), "reserved");
    assert_eq!(u64_at(196), 0x12);
    assert_eq!((b[204], b[205]), (0x04, 0x03));
    assert_eq!((u64_at(206), u64_at(214)), (0x13, 0x14));
    assert_eq!(u64_at(204 + 7 * 18 + 10), 0x15);
}

/// Runs are numbered per market, in the order they start, and open only in
/// that order: the market's next unopened run, nothing earlier, later,
/// repeated, 0, or of a market without an entry. Markets do not wait for
/// each other.
#[test]
fn run_table_orders_runs_per_market() {
    let mut t = RunTable::default();
    assert_eq!(code(t.open_run(0, 1)), OUT_OF_ORDER, "no entry yet");
    // Market 0 (index 0 is a real market: an entry is in use by `started`).
    assert_eq!(t.start_run(0).unwrap(), 1);
    assert_eq!(t.start_run(5).unwrap(), 2, "a new market starts at high");
    assert_eq!(t.start_run(0).unwrap(), 2);
    assert_eq!(t.start_run(5).unwrap(), 3);
    assert_eq!(t.high, 3);
    let before = t;
    for (market, ordinal, label) in [
        (0, 2, "a later run first"),
        (0, 0, "no ordinal"),
        (0, 3, "not started"),
        (5, 3, "market 5's later run first"),
        (5, 1, "market 0's ordinal in market 5"),
        (6, 1, "a market without an entry"),
    ] {
        assert_eq!(code(t.open_run(market, ordinal)), OUT_OF_ORDER, "{label}");
        assert_eq!(t, before, "{label}: nothing written");
    }
    // Market 5's first run opens while market 0's waits.
    t.open_run(5, 2).unwrap();
    t.open_run(0, 1).unwrap();
    assert_eq!(code(t.open_run(0, 1)), OUT_OF_ORDER, "opened twice");
    t.open_run(0, 2).unwrap();
    t.open_run(5, 3).unwrap();
    assert_eq!(code(t.open_run(5, 4)), OUT_OF_ORDER, "past started");
    assert_eq!(
        (t.entries[0], t.entries[1]),
        (
            RunOrderEntry {
                market_index: 0,
                started: 2,
                opened: 2
            },
            RunOrderEntry {
                market_index: 5,
                started: 3,
                opened: 3
            }
        )
    );
}

/// Eight markets with unopened runs: a ninth is `RunTableFull`, nothing
/// written. Once a market's runs are all opened, the lowest-index such entry
/// is taken for the new market; a market's own entry is always used first,
/// even with a free or fully opened entry before it.
#[test]
fn run_table_eviction() {
    let mut t = RunTable::default();
    for m in 0..8u16 {
        t.start_run(10 + m).unwrap();
    }
    assert_eq!(t.high, 8);
    let full = t;
    assert_eq!(code(t.start_run(30)), TABLE_FULL);
    assert_eq!(t, full, "nothing written");
    // A market already in the table still numbers its runs.
    assert_eq!(t.start_run(13).unwrap(), 5);
    // Open markets 15 (entry 5) and 12 (entry 2): entry 2 is taken first.
    t.open_run(15, 6).unwrap();
    t.open_run(12, 3).unwrap();
    assert_eq!(t.start_run(30).unwrap(), 9);
    assert_eq!(
        t.entries[2],
        RunOrderEntry {
            market_index: 30,
            started: 9,
            opened: 8
        }
    );
    assert_eq!(t.start_run(31).unwrap(), 10, "then entry 5");
    assert_eq!(t.entries[5].market_index, 31);
    assert_eq!(code(t.start_run(32)), TABLE_FULL);
    // Market 31's own entry, though entry 2 (market 30) is not evictable
    // and no other is: its own entry is found first.
    assert_eq!(t.start_run(31).unwrap(), 11);
    // A fully opened market keeps its own entry, though a fully opened
    // entry comes before it and a free one after it.
    let mut u = RunTable::default();
    u.start_run(4).unwrap();
    u.start_run(9).unwrap();
    u.open_run(4, 1).unwrap();
    u.open_run(9, 2).unwrap();
    assert_eq!(u.start_run(9).unwrap(), 3);
    assert_eq!(
        (u.entries[0].market_index, u.entries[1].market_index),
        (4, 9)
    );
    assert_eq!(
        u.entries[2],
        RunOrderEntry::default(),
        "free entry untouched"
    );
}

/// Ordinals are never reused in a market. Market 3's entry (ordinals 1..=2)
/// is evicted and recreated: its new runs take ordinals above every ordinal
/// ever issued, an ordinal it already opened cannot open again, and none
/// collides with an earlier one. Overflow is refused.
#[test]
fn run_table_never_reuses_an_ordinal() {
    let mut t = RunTable::default();
    assert_eq!(t.start_run(3).unwrap(), 1);
    assert_eq!(t.start_run(3).unwrap(), 2);
    // Fill the other seven entries with unopened runs; once market 3's runs
    // are opened, a new market evicts it.
    for m in 0..7u16 {
        t.start_run(100 + m).unwrap();
    }
    assert_eq!(t.high, 9);
    assert_eq!(code(t.start_run(50)), TABLE_FULL, "market 3 not opened");
    t.open_run(3, 1).unwrap();
    t.open_run(3, 2).unwrap();
    assert_eq!(t.start_run(50).unwrap(), 10, "market 3's entry evicted");
    assert!(t.entries.iter().all(|e| e.market_index != 3));
    t.open_run(50, 10).unwrap();
    // Market 3 comes back in the entry market 50 left.
    assert_eq!(t.start_run(3).unwrap(), 11);
    let back = t;
    for old in [1, 2, 10] {
        assert_eq!(code(t.open_run(3, old)), OUT_OF_ORDER, "ordinal {old}");
        assert_eq!(t, back);
    }
    assert_eq!(t.start_run(3).unwrap(), 12);
    t.open_run(3, 11).unwrap();
    t.open_run(3, 12).unwrap();
    // Exhaustion is refused, not wrapped.
    let mut x = RunTable::default();
    x.high = u64::MAX;
    assert_eq!(
        code(x.start_run(1)),
        u32::from(crate::errors::VegaError::MathOverflow)
    );
    let mut y = RunTable::default();
    y.entries[0] = RunOrderEntry {
        market_index: 1,
        started: u64::MAX,
        opened: u64::MAX,
    };
    assert_eq!(
        code(y.open_run(1, 0)),
        u32::from(crate::errors::VegaError::MathOverflow)
    );
}

/// A fill joins its open run only while that run is its market's latest
/// started run: interleaved orders A, B, A refuse A's second fill until A's
/// run is opened (it then starts a run of its own). Other markets' runs do
/// not supersede it; a market without an entry, or ordinal 0, is refused.
#[test]
fn a_fill_joins_only_the_latest_run() {
    let mut t = RunTable::default();
    let a = t.start_run(4).unwrap();
    t.require_latest(4, a).unwrap();
    t.start_run(9).unwrap();
    t.require_latest(4, a).expect("another market's run does not supersede");
    let b = t.start_run(4).unwrap();
    let before = t;
    assert_eq!(code(t.require_latest(4, a)), SUPERSEDED, "B started after A");
    t.require_latest(4, b).unwrap();
    assert_eq!(code(t.require_latest(4, 0)), SUPERSEDED, "no ordinal");
    assert_eq!(code(t.require_latest(5, b)), SUPERSEDED, "no entry");
    assert_eq!(t, before, "reads only");
    // A opens; A's next fill starts a run after B's.
    t.open_run(4, a).unwrap();
    assert_eq!(t.start_run(4).unwrap(), b + 1);
    assert_eq!(code(t.require_latest(4, b)), SUPERSEDED);
}

/// A run holds others back only when a later run of its market waits
/// behind it. A full table does not count: no fill starts a run without a
/// Valid reading, and at Valid the waiting runs open with their entries.
#[test]
fn an_unopened_run_holds_back_only_a_later_run() {
    let mut t = RunTable::default();
    let first = t.start_run(2).unwrap();
    let at = t.open_slot(2, first).unwrap();
    assert!(!t.holds_back(at, first), "alone");
    let second = t.start_run(2).unwrap();
    assert!(t.holds_back(at, first), "a later run waits");
    assert!(!t.holds_back(at, second), "the latest run");
    // Seven other markets with unopened runs: no entry is free.
    for m in 0..7u16 {
        t.start_run(20 + m).unwrap();
    }
    let mut probe = t;
    assert_eq!(code(probe.start_run(40)), TABLE_FULL);
    assert!(!t.holds_back(at, second), "a full table holds nothing back");
    let other = t.open_slot(20, t.entries[1].started).unwrap();
    assert!(!t.holds_back(other, t.entries[1].started), "nor for another market");
    assert!(t.holds_back(at, first), "the later run still waits");
    assert!(!t.holds_back(RUN_TABLE_ENTRIES, first), "no such entry");
}

/// The three slice ceilings come out of the reserved bytes and are appended
/// after the existing ones, so the config keeps its size and every existing
/// ceiling its offset.
#[test]
fn copy_config_len_is_unchanged() {
    assert_eq!(CopyCeilings::SIZE, 58);
    assert_eq!(COPY_CONFIG_RESERVED, 56);
    assert_eq!(CopyConfig::LEN, 156);
    let c = CopyCeilings {
        max_followers_per_slice: 0x0102,
        max_bbo_spread_bps: 0x0304,
        max_slice_band_bps: 0x0506,
        slice_lifetime_slots: 0x0708_090a,
        ..Default::default()
    };
    let b = c.try_to_vec().unwrap();
    assert_eq!(b.len(), CopyCeilings::SIZE);
    assert_eq!(&b[48..50], &0x0102u16.to_le_bytes());
    assert_eq!(&b[50..52], &0x0304u16.to_le_bytes());
    assert_eq!(&b[52..54], &0x0506u16.to_le_bytes());
    assert_eq!(&b[54..58], &0x0708_090au32.to_le_bytes());
    let mut config = zeroed::<CopyConfig>(CopyConfig::LEN);
    config.ceilings = c;
    assert_eq!(serialized(&config).len(), CopyConfig::LEN);
}

#[test]
fn copy_slice_len_is_pinned() {
    assert_eq!(SliceMaker::SIZE, 136);
    assert_eq!(
        SliceMaker::default().try_to_vec().unwrap().len(),
        SliceMaker::SIZE
    );
    assert_eq!((MAX_SLICE_MAKERS, MAX_CHUNK_MAKERS), (8, 2));
    assert_eq!(DEFAULT_SLICE_LIFETIME_SLOTS, 150);
    assert_eq!(CopySlice::LEN, 1717);
    let mut s = zeroed::<CopySlice>(CopySlice::LEN);
    s.makers[MAX_SLICE_MAKERS - 1].nonce = u64::MAX;
    s.price_residual = i128::MIN;
    s.reserved = [0xab; COPY_SLICE_RESERVED];
    let b = serialized(&s);
    assert_eq!(b.len(), CopySlice::LEN);
    // The last maker ends where the progress fields start; the run facts
    // (two u64, a byte, the pool, the lot, the held quantity and the
    // collected shares) sit between
    // the progress and the reserved bytes.
    let facts = 8 + 8 + 1 + 32 + 8 + 8 + 16;
    let makers_end = CopySlice::LEN - COPY_SLICE_RESERVED - facts - 4 * 3 - 16 - 32 - 32 - 8;
    assert_eq!(&b[makers_end - 8..makers_end], &u64::MAX.to_le_bytes());
    let residual = CopySlice::LEN - COPY_SLICE_RESERVED - facts - 4 * 3 - 16;
    assert_eq!(&b[residual..residual + 16], &i128::MIN.to_le_bytes());
    assert!(b[CopySlice::LEN - COPY_SLICE_RESERVED..]
        .iter()
        .all(|x| *x == 0xab));
}

#[test]
fn copy_slice_address_is_per_leader_and_sequence() {
    assert_eq!(COPY_SLICE_SEED, b"copy_slice");
    let leader = Pubkey::new_unique();
    let expected = Pubkey::find_program_address(
        &[b"copy_slice", leader.as_ref(), &7u64.to_le_bytes()],
        &crate::ID,
    );
    assert_eq!(CopySlice::find_address(&leader, 7), expected);
    assert_ne!(CopySlice::find_address(&leader, 8).0, expected.0);
    assert_ne!(
        CopySlice::find_address(&Pubkey::new_unique(), 7).0,
        expected.0
    );
}

/// Clients and indexers decode the skip reason by its Borsh tag: append-only.
#[test]
fn copy_skip_reason_tags_are_pinned() {
    use crate::events::CopySkipReason as R;
    let tags = [
        (R::Revoked, 0u8),
        (R::Domain, 1),
        (R::Version, 2),
        (R::AlreadyConsumed, 3),
        (R::Unsupported, 4),
        (R::Expired, 5),
        (R::CopyPaused, 6),
        (R::NewOrdersPaused, 7),
        (R::MarketNotAllowed, 8),
        (R::AboveCeiling, 9),
        (R::LeaderEquity, 10),
        (R::Tolerance, 11),
        (R::NothingToCopy, 12),
        (R::NoLiquidity, 13),
        (R::OppositeHolding, 14),
        (R::MarketLimit, 15),
        (R::StrategyPaused, 16),
        (R::StrategyHeld, 17),
        (R::StrategyWindingDown, 18),
        (R::StrategyMode, 19),
        (R::StrategyVersion, 20),
        (R::StrategyRoleKey, 21),
        (R::FollowerLeads, 22),
        (R::SignalAge, 23),
        (R::NotAllocated, 24),
        (R::BeforeSubscription, 25),
    ];
    for (reason, tag) in tags {
        assert_eq!(reason.try_to_vec().unwrap(), vec![tag], "{reason:?}");
    }
}

/// Every field's byte offset (discriminator included), so the instructions
/// and clients that read a slice agree on one layout.
#[test]
fn copy_slice_field_offsets_are_pinned() {
    let mut s = zeroed::<CopySlice>(CopySlice::LEN);
    s.version = 0xa1;
    s.bump = 0xa2;
    s.vega_state = Pubkey::new_from_array([0xa3; 32]);
    s.rent_payer = Pubkey::new_from_array([0xa4; 32]);
    s.leader_trader_account = Pubkey::new_from_array([0xa5; 32]);
    s.strategy_fill = Pubkey::new_from_array([0xa6; 32]);
    s.perp_market = Pubkey::new_from_array([0xa7; 32]);
    s.market_index = 0x0102;
    s.sequence = 0x03;
    s.leader_side = 0x04;
    s.leader_quantity = 0x05;
    s.leader_before = -6;
    s.leader_after = 7;
    s.leader_equity = 8;
    s.leader_notional = 9;
    s.signal_ts = 10;
    s.entries_allowed = true;
    s.sealed = true;
    s.opened_slot = 11;
    s.deadline_slot = 12;
    s.bid = 13;
    s.ask = 14;
    s.mid = 15;
    s.bid_digest = [0xb1; 32];
    s.ask_digest = [0xb2; 32];
    s.demand = [[16, 17], [18, 19]];
    s.excess_side = 0x14;
    s.cross = 21;
    s.maker_total = 22;
    s.slice_price = 23;
    s.served = [24, 25];
    s.maker_count = 0x1a;
    *s.makers[0] = SliceMaker {
        trader_account: Pubkey::new_from_array([0xc1; 32]),
        digest: [0xc2; 32],
        price: 27,
        reserve: 28,
        prior: 29,
        consumed: 30,
        agent: Pubkey::new_from_array([0xc3; 32]),
        nonce: 0x30,
    };
    s.makers[MAX_SLICE_MAKERS - 1].nonce = 31;
    s.cross_used = 32;
    s.served_used = [[33, 34], [35, 36]];
    s.demand_seen = [[37, 38], [39, 40]];
    s.price_residual = -41;
    s.chunks = 42;
    s.followers_settled = 43;
    s.followers_skipped = 44;
    s.leader_entry_quantity = 45;
    s.run_first_slot = 46;
    s.entries_skip = 0x2f;
    s.pool = Pubkey::new_from_array([0xd1; 32]);
    s.lot = 47;
    s.leader_exit_held_quantity = 48;
    s.residual_shares = -49;
    let b = serialized(&s);
    let u64_at = |at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
    let i128_at = |at: usize| i128::from_le_bytes(b[at..at + 16].try_into().unwrap());
    let u32_at = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
    // Header 8..180.
    assert_eq!((b[8], b[9]), (0xa1, 0xa2));
    for (at, v) in [(10, 0xa3), (42, 0xa4), (74, 0xa5), (106, 0xa6), (138, 0xa7)] {
        assert!(b[at..at + 32].iter().all(|x| *x == v), "{at}");
    }
    assert_eq!(u16::from_le_bytes([b[170], b[171]]), 0x0102);
    assert_eq!(u64_at(172), 3);
    // Run snapshot 180..262.
    assert_eq!((b[180], u64_at(181)), (4, 5));
    assert_eq!((i128_at(189), i128_at(205), i128_at(221)), (-6, 7, 8));
    assert_eq!(u128::from_le_bytes(b[237..253].try_into().unwrap()), 9);
    assert_eq!((u64_at(253), b[261]), (10, 1));
    // Plan 262..441.
    assert_eq!((b[262], u64_at(263), u64_at(271)), (1, 11, 12));
    assert_eq!((u64_at(279), u64_at(287), u64_at(295)), (13, 14, 15));
    assert!(b[303..335].iter().all(|x| *x == 0xb1));
    assert!(b[335..367].iter().all(|x| *x == 0xb2));
    assert_eq!(
        (u64_at(367), u64_at(375), u64_at(383), u64_at(391)),
        (16, 17, 18, 19)
    );
    assert_eq!(
        (b[399], u64_at(400), u64_at(408), u64_at(416)),
        (0x14, 21, 22, 23)
    );
    assert_eq!((u64_at(424), u64_at(432), b[440]), (24, 25, 0x1a));
    // Makers 441..1529, 136 bytes each.
    assert!(b[441..473].iter().all(|x| *x == 0xc1));
    assert!(b[473..505].iter().all(|x| *x == 0xc2));
    assert_eq!(
        (u64_at(505), u64_at(513), u64_at(521), u64_at(529)),
        (27, 28, 29, 30)
    );
    assert!(b[537..569].iter().all(|x| *x == 0xc3));
    assert_eq!(u64_at(569), 0x30);
    assert_eq!(u64_at(441 + 136 * (MAX_SLICE_MAKERS - 1) + 128), 31);
    // Progress 1529..1629.
    assert_eq!(u64_at(1529), 32);
    assert_eq!(
        (u64_at(1537), u64_at(1545), u64_at(1553), u64_at(1561)),
        (33, 34, 35, 36)
    );
    assert_eq!(
        (u64_at(1569), u64_at(1577), u64_at(1585), u64_at(1593)),
        (37, 38, 39, 40)
    );
    assert_eq!(i128_at(1601), -41);
    assert_eq!((u32_at(1617), u32_at(1621), u32_at(1625)), (42, 43, 44));
    // Run facts the chunks read, then the pool and the lot, after the
    // progress fields.
    assert_eq!((u64_at(1629), u64_at(1637), b[1645]), (45, 46, 0x2f));
    assert!(b[1646..1678].iter().all(|x| *x == 0xd1));
    assert_eq!(u64_at(1678), 47);
    // The held part of the run, then the collected shares, appended before
    // the reserved bytes.
    assert_eq!(u64_at(1686), 48);
    assert_eq!(i128_at(1694), -49);
    assert!(b[1710..].iter().all(|x| *x == 0));
    assert_eq!(b.len(), 1717);
}
