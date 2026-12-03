//! Reads a vega-oracle `PriceFeed`: the only price source Vega uses.
//!
//! The feed is read at fixed byte offsets rather than Borsh-deserialized: the
//! 912-byte premium ring would cost compute and stack on every market read,
//! and Vega needs none of it. `oracle_feed/tests.rs` serializes a populated
//! `vega_oracle::state::PriceFeed` and pins every offset below against it, and
//! the length, discriminator and version checks refuse any other layout.
//!
//! vega-oracle records what its publisher sends and leaves staleness and
//! confidence to the reader, so Vega applies them here. Vega requires at
//! least one source (`source_count >= 1`); it applies no larger quorum. The
//! feed has no pause or status flag: a feed that stops publishing reads as
//! stale.
//!
//! Every price is in 6-decimal USD, the unit of every Vega price: a feed with
//! any other exponent is refused, so no value is ever rescaled or rounded.
use crate::{errors::VegaError, oracle::MAX_PUBLISHED_PRICE_6DEC};
use anchor_lang::{prelude::*, Discriminator};
use vega_oracle::{constants::ACCOUNT_VERSION, state::PriceFeed};

/// Account length of a version-1 `PriceFeed`.
pub const FEED_LEN: usize = PriceFeed::LEN;
/// The only feed exponent Vega accepts.
pub const FEED_EXPO: i8 = -6;

// Byte offsets of the fields read, in the Borsh layout of `PriceFeed`.
pub(crate) const OFF_VERSION: usize = 8;
pub(crate) const OFF_PRICE: usize = 113;
pub(crate) const OFF_CONF: usize = 121;
pub(crate) const OFF_EXPO: usize = 129;
pub(crate) const OFF_PUBLISH_TS: usize = 130;
pub(crate) const OFF_MARK: usize = 146;
pub(crate) const OFF_TWAP: usize = 154;
pub(crate) const OFF_MARK_TS: usize = 162;
pub(crate) const OFF_SOURCE_COUNT: usize = 174;

/// The index fields of a feed, validated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeedIndex {
    pub price: u64,
    pub conf: u64,
    pub publish_ts: i64,
    pub source_count: u8,
}

/// The mark Vega values positions at (the feed's TWAP), validated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeedMark {
    pub price: u64,
    pub publish_ts: i64,
}

/// Whether `ai` can be a feed: owned by the vega-oracle program this build
/// trusts, and not a program. Only vega-oracle can create an account it owns
/// with the `PriceFeed` discriminator, so this plus `check_layout` proves a
/// genuine feed; which feed is the caller's binding check.
pub fn is_feed_account(ai: &AccountInfo) -> bool {
    *ai.owner == vega_oracle::ID && !ai.executable
}

/// Length, discriminator, layout version and exponent (`InvalidOracle`).
pub fn check_layout(data: &[u8]) -> Result<()> {
    require!(
        data.len() == FEED_LEN
            && data[..8] == *PriceFeed::DISCRIMINATOR
            && data[OFF_VERSION] == ACCOUNT_VERSION
            && data[OFF_EXPO] as i8 == FEED_EXPO,
        VegaError::InvalidOracle
    );
    Ok(())
}

// Callers read only fixed offsets inside a feed whose exact length was
// checked first.
fn bytes8(data: &[u8], off: usize) -> [u8; 8] {
    let mut b = [0u8; 8];
    b.copy_from_slice(&data[off..off + 8]);
    b
}

fn u64_at(data: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(bytes8(data, off))
}

fn i64_at(data: &[u8], off: usize) -> i64 {
    i64::from_le_bytes(bytes8(data, off))
}

/// The age of an observation stamped `ts`, which must be set and not after
/// `now` (`InvalidOracle`): vega-oracle accepts stamps a few seconds ahead
/// of the cluster clock, and Vega refuses them until the clock catches up
/// rather than count a future stamp as fresh. Collateral valuation reads
/// through `read_index_unless_ahead`, which counts such a feed 0 instead.
fn age(ts: i64, now: i64) -> Result<i64> {
    require!(ts != 0 && ts <= now, VegaError::InvalidOracle);
    now.checked_sub(ts)
        .ok_or_else(|| error!(VegaError::MathOverflow))
}

/// The feed's index, after `check_layout`:
/// - `0 < price <= MAX_PUBLISHED_PRICE_6DEC` and at least one source
///   (`OracleSanityFailed`; a never-published feed has price 0);
/// - `publish_ts` set and not after `now` (`InvalidOracle`);
/// - at most `max_staleness_secs` old (`OracleStale`);
/// - `conf * 10_000 <= max_conf_bps * price` (`OracleConfidenceTooWide`).
///   Compared exactly, without dividing, so a confidence a fraction of a
///   basis point over the limit is refused.
pub fn read_index(
    data: &[u8],
    now: i64,
    max_staleness_secs: i64,
    max_conf_bps: u64,
) -> Result<FeedIndex> {
    check_layout(data)?;
    index_fields(data, now, max_staleness_secs, max_conf_bps)
}

/// When the feed's index was last published (0 = never), after
/// `check_layout`.
pub fn publish_ts(data: &[u8]) -> Result<i64> {
    check_layout(data)?;
    Ok(i64_at(data, OFF_PUBLISH_TS))
}

/// `read_index` for collateral valuation: `Ok(None)` when the index is
/// stamped after `now`, after the same layout check (a layout error still
/// refuses); otherwise exactly `read_index`.
pub fn read_index_unless_ahead(
    data: &[u8],
    now: i64,
    max_staleness_secs: i64,
    max_conf_bps: u64,
) -> Result<Option<FeedIndex>> {
    check_layout(data)?;
    if i64_at(data, OFF_PUBLISH_TS) > now {
        return Ok(None);
    }
    index_fields(data, now, max_staleness_secs, max_conf_bps).map(Some)
}

// Fields are read at fixed offsets without bounds checks (a short buffer panics),
// so every caller must run check_layout first.
fn index_fields(
    data: &[u8],
    now: i64,
    max_staleness_secs: i64,
    max_conf_bps: u64,
) -> Result<FeedIndex> {
    let price = u64_at(data, OFF_PRICE);
    let source_count = data[OFF_SOURCE_COUNT];
    require!(
        price > 0 && price <= MAX_PUBLISHED_PRICE_6DEC && source_count >= 1,
        VegaError::OracleSanityFailed
    );
    let publish_ts = i64_at(data, OFF_PUBLISH_TS);
    require!(
        age(publish_ts, now)? <= max_staleness_secs,
        VegaError::OracleStale
    );
    let conf = u64_at(data, OFF_CONF);
    require!(
        u128::from(conf) * 10_000 <= u128::from(max_conf_bps) * u128::from(price),
        VegaError::OracleConfidenceTooWide
    );
    Ok(FeedIndex {
        price,
        conf,
        publish_ts,
        source_count,
    })
}

/// A market's index and mark, after `check_layout`. The index as
/// `read_index`; the mark is the feed's TWAP, aged by `mark_publish_ts`
/// only (never the index's stamp, so a fresh index cannot make a stale mark
/// look fresh): `0 < twap <= MAX_PUBLISHED_PRICE_6DEC` and its stamp set and
/// not after `now` (`InvalidOracle`), at most `max_staleness_secs` old
/// (`OracleStale`).
pub fn read_market(
    data: &[u8],
    now: i64,
    max_staleness_secs: i64,
    max_conf_bps: u64,
) -> Result<(FeedIndex, FeedMark)> {
    check_layout(data)?;
    let index = index_fields(data, now, max_staleness_secs, max_conf_bps)?;
    let price = u64_at(data, OFF_TWAP);
    let publish_ts = i64_at(data, OFF_MARK_TS);
    require!(
        price > 0 && price <= MAX_PUBLISHED_PRICE_6DEC,
        VegaError::InvalidOracle
    );
    require!(
        age(publish_ts, now)? <= max_staleness_secs,
        VegaError::OracleStale
    );
    Ok((index, FeedMark { price, publish_ts }))
}

/// Test fixtures: the bytes of a published feed and in-place updates of its
/// index and mark, as vega-oracle's `publish_price` and `publish_mark_twap`
/// would leave them (the mark and TWAP set to the same value). Never in the
/// deployed program.
#[cfg(any(test, feature = "integration-tests"))]
pub mod fixture {
    use super::*;
    use anchor_lang::AccountSerialize;

    /// A feed with index `price` (confidence 1 bp, one source) stamped
    /// `index_ts`, and mark and TWAP `mark` stamped `mark_ts`.
    pub fn feed_bytes(price: u64, index_ts: i64, mark: u64, mark_ts: i64) -> Vec<u8> {
        let feed = PriceFeed {
            version: ACCOUNT_VERSION,
            feed_id: [0; 32],
            publisher: Pubkey::default(),
            pending_publisher: Pubkey::default(),
            nomination_epoch: 0,
            price,
            conf: (price / 10_000).max(1),
            expo: FEED_EXPO,
            publish_ts: index_ts,
            publish_slot: 0,
            mark,
            twap: mark,
            mark_publish_ts: mark_ts,
            twap_window_s: 30,
            source_count: 1,
            premiums: Default::default(),
            max_step_bps: 0,
            step_window_s: 0,
            stale_reset_s: 0,
            bump: 255,
        };
        let mut out = Vec::with_capacity(FEED_LEN);
        feed.try_serialize(&mut out).unwrap();
        out
    }

    /// Overwrite the index of feed bytes, as `publish_price` would.
    pub fn set_index(data: &mut [u8], price: u64, ts: i64) {
        data[OFF_PRICE..OFF_PRICE + 8].copy_from_slice(&price.to_le_bytes());
        data[OFF_CONF..OFF_CONF + 8].copy_from_slice(&(price / 10_000).max(1).to_le_bytes());
        data[OFF_PUBLISH_TS..OFF_PUBLISH_TS + 8].copy_from_slice(&ts.to_le_bytes());
        data[OFF_SOURCE_COUNT] = 1;
    }

    /// Overwrite the index confidence of feed bytes.
    pub fn set_conf(data: &mut [u8], conf: u64) {
        data[OFF_CONF..OFF_CONF + 8].copy_from_slice(&conf.to_le_bytes());
    }

    /// Overwrite the index source count of feed bytes.
    pub fn set_source_count(data: &mut [u8], count: u8) {
        data[OFF_SOURCE_COUNT] = count;
    }

    /// Overwrite the exponent byte of feed bytes.
    pub fn set_expo(data: &mut [u8], expo: i8) {
        data[OFF_EXPO] = expo as u8;
    }

    /// Overwrite the layout version byte of feed bytes.
    pub fn set_version(data: &mut [u8], version: u8) {
        data[OFF_VERSION] = version;
    }

    /// Overwrite the mark and TWAP of feed bytes, as `publish_mark_twap` would.
    pub fn set_mark(data: &mut [u8], mark: u64, ts: i64) {
        data[OFF_MARK..OFF_MARK + 8].copy_from_slice(&mark.to_le_bytes());
        data[OFF_TWAP..OFF_TWAP + 8].copy_from_slice(&mark.to_le_bytes());
        data[OFF_MARK_TS..OFF_MARK_TS + 8].copy_from_slice(&ts.to_le_bytes());
    }

    /// The (TWAP, stamp) of feed bytes.
    pub fn mark(data: &[u8]) -> (u64, i64) {
        (u64_at(data, OFF_TWAP), i64_at(data, OFF_MARK_TS))
    }

    /// The (price, stamp) of feed bytes' index.
    pub fn index(data: &[u8]) -> (u64, i64) {
        (u64_at(data, OFF_PRICE), i64_at(data, OFF_PUBLISH_TS))
    }
}

#[cfg(test)]
mod tests;
