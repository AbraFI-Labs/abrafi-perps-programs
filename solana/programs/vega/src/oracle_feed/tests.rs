use super::*;
use anchor_lang::{AccountDeserialize, AccountSerialize};
use vega_oracle::state::{HourPremium, PremiumRing};

const NOW: i64 = 1_800_000_000;
const PRICE: u64 = 73_000_000_000;
const STALE: i64 = 60;
const CONF_BPS: u64 = 200;

/// A fully populated feed, every field distinct, so a wrong offset reads a
/// wrong value.
fn feed() -> PriceFeed {
    let mut ring = PremiumRing::default();
    for (i, slot) in ring.0.iter_mut().enumerate() {
        *slot = HourPremium {
            hour_ts: 3_600 * (i as i64 + 1),
            premium_avg: -(i as i64) - 7,
            samples: 9,
            skipped: false,
        };
    }
    PriceFeed {
        version: ACCOUNT_VERSION,
        feed_id: [0xa1; 32],
        publisher: Pubkey::new_from_array([0xb2; 32]),
        pending_publisher: Pubkey::new_from_array([0xc3; 32]),
        nomination_epoch: 0x0102_0304_0506_0708,
        price: PRICE,
        conf: PRICE / 10_000,
        expo: FEED_EXPO,
        publish_ts: NOW - 1,
        publish_slot: 0x1111_2222_3333_4444,
        mark: PRICE + 11,
        twap: PRICE + 22,
        mark_publish_ts: NOW - 2,
        twap_window_s: 0x5566_7788,
        source_count: 3,
        premiums: ring,
        max_step_bps: 0x99aa,
        step_window_s: 0xbbcc_ddee,
        stale_reset_s: 0x1357_9bdf,
        bump: 0xfe,
    }
}

fn bytes(f: &PriceFeed) -> Vec<u8> {
    let mut out = Vec::new();
    f.try_serialize(&mut out).unwrap();
    out
}

fn with(edit: impl FnOnce(&mut PriceFeed)) -> Vec<u8> {
    let mut f = feed();
    edit(&mut f);
    bytes(&f)
}

fn code(r: Result<impl std::fmt::Debug>) -> u32 {
    match r.unwrap_err() {
        Error::AnchorError(e) => e.error_code_number,
        e => panic!("{e:?}"),
    }
}

fn is(r: Result<impl std::fmt::Debug>, e: VegaError) {
    assert_eq!(code(r), u32::from(e));
}

#[test]
fn offsets_match_the_borsh_layout() {
    let f = feed();
    let d = bytes(&f);
    assert_eq!(d.len(), FEED_LEN);
    assert_eq!(FEED_LEN, 1098);
    assert_eq!(&d[..8], PriceFeed::DISCRIMINATOR);
    assert_eq!(d[OFF_VERSION], f.version);
    assert_eq!(u64_at(&d, OFF_PRICE), f.price);
    assert_eq!(u64_at(&d, OFF_CONF), f.conf);
    assert_eq!(d[OFF_EXPO] as i8, f.expo);
    assert_eq!(i64_at(&d, OFF_PUBLISH_TS), f.publish_ts);
    assert_eq!(u64_at(&d, OFF_TWAP), f.twap);
    assert_eq!(i64_at(&d, OFF_MARK_TS), f.mark_publish_ts);
    assert_eq!(d[OFF_SOURCE_COUNT], f.source_count);
    // The fields between and after those read are where the layout says.
    assert_eq!(&d[9..41], &f.feed_id);
    assert_eq!(u64_at(&d, 138), f.publish_slot);
    assert_eq!(u64_at(&d, OFF_MARK), f.mark);
    assert_eq!(*d.last().unwrap(), f.bump);
}

#[test]
fn a_fresh_feed_reads_index_and_twap() {
    let d = bytes(&feed());
    let (index, mark) = read_market(&d, NOW, STALE, CONF_BPS).unwrap();
    assert_eq!(
        index,
        FeedIndex {
            price: PRICE,
            conf: PRICE / 10_000,
            publish_ts: NOW - 1,
            source_count: 3
        }
    );
    // The mark is the TWAP, not the instantaneous mark.
    assert_eq!(
        mark,
        FeedMark {
            price: PRICE + 22,
            publish_ts: NOW - 2
        }
    );
    assert_eq!(read_index(&d, NOW, STALE, CONF_BPS).unwrap(), index);
}

#[test]
fn layout_is_refused_unless_exact() {
    let good = bytes(&feed());
    let mut short = good.clone();
    short.pop();
    let mut long = good.clone();
    long.push(0);
    let mut disc = good.clone();
    disc[0] ^= 1;
    let mut version = good.clone();
    version[OFF_VERSION] = 2;
    for d in [short, long, disc, version, Vec::new(), vec![0; FEED_LEN]] {
        is(
            read_market(&d, NOW, STALE, CONF_BPS),
            VegaError::InvalidOracle,
        );
        is(
            read_index(&d, NOW, STALE, CONF_BPS),
            VegaError::InvalidOracle,
        );
    }
    for expo in [-8, -5, 0] {
        is(
            read_market(&with(|f| f.expo = expo), NOW, STALE, CONF_BPS),
            VegaError::InvalidOracle,
        );
    }
}

#[test]
fn index_price_bounds_and_sources() {
    is(
        read_index(&with(|f| f.price = 0), NOW, STALE, CONF_BPS),
        VegaError::OracleSanityFailed,
    );
    is(
        read_index(
            &with(|f| {
                f.price = MAX_PUBLISHED_PRICE_6DEC + 1;
                f.conf = 0
            }),
            NOW,
            STALE,
            CONF_BPS,
        ),
        VegaError::OracleSanityFailed,
    );
    assert!(read_index(
        &with(|f| {
            f.price = MAX_PUBLISHED_PRICE_6DEC;
            f.conf = 0
        }),
        NOW,
        STALE,
        CONF_BPS
    )
    .is_ok());
    is(
        read_index(&with(|f| f.source_count = 0), NOW, STALE, CONF_BPS),
        VegaError::OracleSanityFailed,
    );
    assert!(read_index(&with(|f| f.source_count = 1), NOW, STALE, CONF_BPS).is_ok());
}

#[test]
fn a_never_published_feed_has_no_price() {
    let d = with(|f| {
        f.price = 0;
        f.conf = 0;
        f.publish_ts = 0;
        f.source_count = 0;
        f.mark = 0;
        f.twap = 0;
        f.mark_publish_ts = 0;
    });
    is(
        read_index(&d, NOW, STALE, CONF_BPS),
        VegaError::OracleSanityFailed,
    );
    is(
        read_market(&d, NOW, STALE, CONF_BPS),
        VegaError::OracleSanityFailed,
    );
    // Index published, mark not yet.
    let d = with(|f| {
        f.mark = 0;
        f.twap = 0;
        f.mark_publish_ts = 0
    });
    is(
        read_market(&d, NOW, STALE, CONF_BPS),
        VegaError::InvalidOracle,
    );
    let d = with(|f| f.mark_publish_ts = 0);
    is(
        read_market(&d, NOW, STALE, CONF_BPS),
        VegaError::InvalidOracle,
    );
}

#[test]
fn index_staleness_at_the_limit() {
    assert!(read_index(&with(|f| f.publish_ts = NOW - STALE), NOW, STALE, CONF_BPS).is_ok());
    is(
        read_index(
            &with(|f| f.publish_ts = NOW - STALE - 1),
            NOW,
            STALE,
            CONF_BPS,
        ),
        VegaError::OracleStale,
    );
    assert!(read_index(&with(|f| f.publish_ts = NOW), NOW, STALE, CONF_BPS).is_ok());
    is(
        read_index(&with(|f| f.publish_ts = NOW + 1), NOW, STALE, CONF_BPS),
        VegaError::InvalidOracle,
    );
}

#[test]
fn mark_staleness_at_the_limit() {
    assert!(read_market(
        &with(|f| f.mark_publish_ts = NOW - STALE),
        NOW,
        STALE,
        CONF_BPS
    )
    .is_ok());
    is(
        read_market(
            &with(|f| f.mark_publish_ts = NOW - STALE - 1),
            NOW,
            STALE,
            CONF_BPS,
        ),
        VegaError::OracleStale,
    );
    is(
        read_market(&with(|f| f.mark_publish_ts = NOW + 1), NOW, STALE, CONF_BPS),
        VegaError::InvalidOracle,
    );
}

#[test]
fn index_and_mark_age_independently() {
    // Stale index, fresh mark: refused on the index.
    let d = with(|f| {
        f.publish_ts = NOW - STALE - 1;
        f.mark_publish_ts = NOW
    });
    is(
        read_market(&d, NOW, STALE, CONF_BPS),
        VegaError::OracleStale,
    );
    is(read_index(&d, NOW, STALE, CONF_BPS), VegaError::OracleStale);
    // Fresh index, stale mark: the index alone still reads.
    let d = with(|f| {
        f.publish_ts = NOW;
        f.mark_publish_ts = NOW - STALE - 1
    });
    is(
        read_market(&d, NOW, STALE, CONF_BPS),
        VegaError::OracleStale,
    );
    assert!(read_index(&d, NOW, STALE, CONF_BPS).is_ok());
}

#[test]
fn mark_bounds() {
    is(
        read_market(&with(|f| f.twap = 0), NOW, STALE, CONF_BPS),
        VegaError::InvalidOracle,
    );
    is(
        read_market(
            &with(|f| f.twap = MAX_PUBLISHED_PRICE_6DEC + 1),
            NOW,
            STALE,
            CONF_BPS,
        ),
        VegaError::InvalidOracle,
    );
    assert!(read_market(
        &with(|f| f.twap = MAX_PUBLISHED_PRICE_6DEC),
        NOW,
        STALE,
        CONF_BPS
    )
    .is_ok());
    // The instantaneous mark is not read.
    assert!(read_market(&with(|f| f.mark = 0), NOW, STALE, CONF_BPS).is_ok());
}

#[test]
fn confidence_at_the_limit() {
    // 200 bps of 1,000,000 is 20,000 exactly.
    let at = with(|f| {
        f.price = 1_000_000;
        f.conf = 20_000
    });
    assert!(read_index(&at, NOW, STALE, CONF_BPS).is_ok());
    let over = with(|f| {
        f.price = 1_000_000;
        f.conf = 20_001
    });
    is(
        read_index(&over, NOW, STALE, CONF_BPS),
        VegaError::OracleConfidenceTooWide,
    );
    is(
        read_market(&over, NOW, STALE, CONF_BPS),
        VegaError::OracleConfidenceTooWide,
    );
    // A zero limit admits only a zero confidence.
    assert!(read_index(&with(|f| f.conf = 0), NOW, STALE, 0).is_ok());
    is(
        read_index(&with(|f| f.conf = 1), NOW, STALE, 0),
        VegaError::OracleConfidenceTooWide,
    );
}

#[test]
fn only_a_non_executable_vega_oracle_account_is_a_feed() {
    let key = Pubkey::new_unique();
    let check = |owner: Pubkey, executable: bool| {
        let (mut lamports, mut data) = (1u64, bytes(&feed()));
        let ai = AccountInfo::new(
            &key,
            false,
            false,
            &mut lamports,
            &mut data,
            &owner,
            executable,
            0,
        );
        is_feed_account(&ai)
    };
    assert!(check(vega_oracle::ID, false));
    assert!(!check(vega_oracle::ID, true));
    assert!(!check(crate::ID, false));
    assert!(!check(Pubkey::new_unique(), false));
}

#[test]
fn fixture_round_trips_through_the_reader() {
    let mut d = fixture::feed_bytes(PRICE, NOW - 5, PRICE + 1, NOW - 4);
    let (index, mark) = read_market(&d, NOW, STALE, CONF_BPS).unwrap();
    assert_eq!(
        (index.price, index.publish_ts, mark.price, mark.publish_ts),
        (PRICE, NOW - 5, PRICE + 1, NOW - 4)
    );
    fixture::set_index(&mut d, 7, NOW);
    fixture::set_mark(&mut d, 9, NOW - 1);
    assert_eq!(
        (fixture::index(&d), fixture::mark(&d)),
        ((7, NOW), (9, NOW - 1))
    );
    let decoded = PriceFeed::try_deserialize(&mut d.as_slice()).unwrap();
    assert_eq!(
        (
            decoded.price,
            decoded.mark,
            decoded.twap,
            decoded.mark_publish_ts
        ),
        (7, 9, 9, NOW - 1)
    );
}

#[test]
fn collateral_read_counts_an_ahead_stamp_as_no_price_after_one_layout_check() {
    let read = |d: &[u8]| read_index_unless_ahead(d, NOW, STALE, CONF_BPS);
    // Not ahead: exactly `read_index`, value and refusals alike.
    let d = with(|f| f.publish_ts = NOW);
    assert_eq!(
        read(&d).unwrap(),
        Some(read_index(&d, NOW, STALE, CONF_BPS).unwrap())
    );
    is(
        read(&with(|f| f.publish_ts = NOW - STALE - 1)),
        VegaError::OracleStale,
    );
    is(
        read(&with(|f| f.source_count = 0)),
        VegaError::OracleSanityFailed,
    );
    // Ahead by any amount: no price, whatever the rest says.
    for ahead in [1, 5, 3_600] {
        assert_eq!(
            read(&with(|f| f.publish_ts = NOW + ahead)).unwrap(),
            None,
            "{ahead}"
        );
        assert_eq!(
            read(&with(|f| {
                f.publish_ts = NOW + ahead;
                f.source_count = 0
            }))
            .unwrap(),
            None
        );
    }
    // A layout error refuses even when the stamp is ahead.
    let ahead = with(|f| f.publish_ts = NOW + 1);
    let mut short = ahead.clone();
    short.pop();
    let mut disc = ahead.clone();
    disc[0] ^= 1;
    let mut version = ahead.clone();
    version[OFF_VERSION] = 2;
    for d in [
        short,
        disc,
        version,
        with(|f| {
            f.publish_ts = NOW + 1;
            f.expo = -8
        }),
    ] {
        is(read(&d), VegaError::InvalidOracle);
    }
}
