//! Account layouts. Borsh-packed: the 8-byte discriminator, `version`, the
//! fields in the order below, then `bump`, with no reserved padding. Vega
//! reads these bytes at fixed offsets, so a field change is a new version
//! and a fresh account, never an in-place append. Sizes are written out
//! field by field below and pinned in `state/tests.rs`.

use anchor_lang::prelude::*;

use crate::constants::PREMIUM_RING_HOURS;

/// Global config, seeds `["oracle_config"]`. One per program; never closed.
#[account]
#[derive(InitSpace, Debug, PartialEq, Eq)]
pub struct OracleConfig {
    /// Layout version; 1.
    pub version: u8,
    /// Creates feeds and proposes publishers and admins. Must be a timelocked
    /// Squads multisig at Vega's config tier: a feed or publisher change moves
    /// every Vega price at once. The program cannot see the timelock; the
    /// deployment checks it.
    pub admin: Pubkey,
    /// Nominee of a two-step admin rotation; `Pubkey::default()` = none.
    pub pending_admin: Pubkey,
    /// Number of admin rotations so far. A publisher nomination records the
    /// epoch it was made in and cannot be accepted in a later one, so an
    /// outgoing admin's nominations die with it, as vega-liquidity clears its
    /// pending proposals on an admin rotation. A counter rather than the
    /// nominating key, so a rotation back to an earlier admin does not revive
    /// that admin's old nominations.
    pub admin_epoch: u64,
    /// Canonical bump of this PDA.
    pub bump: u8,
}

impl OracleConfig {
    /// discriminator + version + admin + pending_admin + admin_epoch + bump.
    pub const LEN: usize = 8 + 1 + 32 + 32 + 8 + 1;

    /// Whether `key` holds or is about to hold the admin role. A feed
    /// publisher must be neither: a price publisher must not hold
    /// configuration powers.
    pub fn is_admin_or_pending(&self, key: &Pubkey) -> bool {
        *key == self.admin || (*key != Pubkey::default() && *key == self.pending_admin)
    }
}

/// One closed hour's average premium, written by `publish_mark_twap`. The
/// oracle records what the price engine publishes and applies no funding
/// policy: it does not zero, drop or re-weight a skipped or short hour.
/// Minimum-sample and restart-gap rules (for example "fewer than 60 samples
/// funds nothing", "skip after a restart gap over 30 minutes") are proposals,
/// not settled policy; any such rule belongs to the funding reader.
///
/// A reader must check `hour_ts == the hour it wants`: slot
/// `(hour / 3600) mod 48` holds whatever hour was last written there, so an
/// unpublished hour (a gap) or an hour overwritten 48 hours later returns a
/// different hour's record.
#[derive(
    AnchorSerialize, AnchorDeserialize, InitSpace, Clone, Copy, Debug, Default, PartialEq, Eq,
)]
pub struct HourPremium {
    /// Start of the hour, unix seconds, a multiple of 3600. 0 = slot unused.
    pub hour_ts: i64,
    /// Average over the hour of the dimensionless premium
    /// `p = (mark - index) / index`, in millionths (`PREMIUM_SCALE`,
    /// 1,000,000 = 100%), the scale of Vega's funding rate
    /// (`rate_millionths`). Computed off chain by the price engine; Vega does
    /// not read it. 0 when `skipped`.
    pub premium_avg: i64,
    /// Number of samples behind `premium_avg`: > 0 for a computed hour (a
    /// zero or invalid denominator yields no sample, so no samples means no
    /// premium), 0 for a skipped hour.
    pub samples: u16,
    /// The engine could not compute this hour (for example a restart gap).
    /// A skipped hour carries `samples == 0` and `premium_avg == 0`.
    pub skipped: bool,
}

impl HourPremium {
    /// hour_ts + premium_avg + samples + skipped.
    pub const LEN: usize = 8 + 8 + 2 + 1;
}

/// The 48-hour premium ring: a record of published closed hours, with no
/// funding policy of its own (see `HourPremium`). Same bytes as a plain
/// `[HourPremium; 48]`
/// (Borsh writes fixed arrays without a length prefix). It is a newtype only
/// so its deserializer can be written by hand: Borsh's generic array reader
/// keeps several copies of the 912-byte array in one frame and overflows the
/// SBF 4 KiB stack limit.
#[derive(AnchorSerialize, InitSpace, Clone, Copy, Debug, PartialEq, Eq)]
pub struct PremiumRing(pub [HourPremium; PREMIUM_RING_HOURS]);

impl Default for PremiumRing {
    fn default() -> Self {
        PremiumRing([HourPremium::default(); PREMIUM_RING_HOURS])
    }
}

impl AnchorDeserialize for PremiumRing {
    #[inline(never)]
    fn deserialize_reader<R: std::io::Read>(reader: &mut R) -> std::io::Result<Self> {
        let mut ring = PremiumRing::default();
        for slot in ring.0.iter_mut() {
            *slot = HourPremium::deserialize_reader(reader)?;
        }
        Ok(ring)
    }
}

/// A price feed, seeds `["feed", feed_id]`. The index (`price`, `conf`,
/// `expo`, `source_count`) and the mark (`mark`, `twap`, the premium ring)
/// keep separate timestamps: `publish_ts` guards only the index and
/// `mark_publish_ts` only the mark and TWAP, so publishing one never makes
/// the other look fresh.
#[account]
#[derive(InitSpace, Debug, PartialEq, Eq)]
pub struct PriceFeed {
    /// Layout version; 1.
    pub version: u8,
    /// Identifier chosen by the admin; the PDA seed.
    pub feed_id: [u8; 32],
    /// The only key that may publish to this feed. Never the oracle admin: a
    /// price publisher must not hold configuration powers.
    pub publisher: Pubkey,
    /// Nominee of a two-step publisher rotation; `Pubkey::default()` = none.
    pub pending_publisher: Pubkey,
    /// `OracleConfig::admin_epoch` when `pending_publisher` was proposed; the
    /// nomination can be accepted only in that epoch.
    pub nomination_epoch: u64,
    /// Index price, `price * 10^expo`; 0 until the first `publish_price`.
    pub price: u64,
    /// Confidence of `price`, same exponent.
    pub conf: u64,
    /// Exponent of `price`, `conf`, `mark` and `twap`; fixed at `init_feed`,
    /// in `MIN_EXPO..=0`. Fixed so every observation of a feed is in the same
    /// units and at a binding precision: a reader never has to reconcile two
    /// exponents, and a publisher cannot change the scale of a live feed.
    pub expo: i8,
    /// Unix seconds of the last `publish_price`; strictly increasing. The
    /// freshness of `price`, `conf` and `source_count` only.
    pub publish_ts: i64,
    /// Cluster slot of the last `publish_price`, from `Clock`.
    pub publish_slot: u64,
    /// Mark price; 0 until the first `publish_mark_twap`.
    pub mark: u64,
    /// Time-weighted average of the mark over `twap_window_s`.
    pub twap: u64,
    /// Unix seconds of the last `publish_mark_twap`; strictly increasing. The
    /// freshness of `mark` and `twap` only. There is no mark slot field: Vega
    /// checks freshness by time only.
    pub mark_publish_ts: i64,
    /// TWAP window the publisher averages over, in seconds; > 0. Set at
    /// `init_feed`.
    pub twap_window_s: u32,
    /// Number of sources behind `price`. Vega refuses 0 and applies no larger
    /// quorum.
    pub source_count: u8,
    /// Closed hours' premiums, hour `h` in slot `(h / 3600) mod 48`.
    pub premiums: PremiumRing,
    /// Step bound in bps per `step_window_s`, at most 10,000; 0 disables it.
    /// It limits EACH PUBLISH against the last stored value of the same field
    /// (`price` against `price`, `mark` against `mark`, `twap` against
    /// `twap`), so consecutive publishes compound: it caps the speed of a
    /// move, not its total. The elapsed time is measured on chain time
    /// (`min(publish_ts, now)` minus the field's stored timestamp). Fixed at
    /// `init_feed`.
    pub max_step_bps: u16,
    /// Window over which `max_step_bps` applies, seconds.
    pub step_window_s: u32,
    /// After more than this many seconds (chain time) since a value's last
    /// publish, the step bound does not apply to it, so a reopen or restart
    /// publishes the real gap at once. At least `step_window_s` when the bound is on.
    pub stale_reset_s: u32,
    /// Canonical bump of this PDA.
    pub bump: u8,
}

impl PriceFeed {
    /// discriminator + version + feed_id + publisher + pending_publisher
    /// + nomination_epoch + price + conf + expo + publish_ts + publish_slot
    /// + mark + twap + mark_publish_ts + twap_window_s + source_count
    /// + premiums + max_step_bps + step_window_s + stale_reset_s + bump.
    pub const LEN: usize = 8
        + 1
        + 32
        + 32
        + 32
        + 8
        + 8
        + 8
        + 1
        + 8
        + 8
        + 8
        + 8
        + 8
        + 4
        + 1
        + PREMIUM_RING_HOURS * HourPremium::LEN
        + 2
        + 4
        + 4
        + 1;

    /// The latest hour written to the ring; 0 when the ring is empty.
    pub fn last_premium_hour_ts(&self) -> i64 {
        self.premiums.0.iter().map(|p| p.hour_ts).max().unwrap_or(0)
    }
}

#[cfg(test)]
mod tests;
