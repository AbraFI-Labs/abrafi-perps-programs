//! Seeds, versions, scales and the publish-time bound. Feed parameters (TWAP
//! window, step bound) are set per feed by `init_feed`, never constants here.

// ---- Seeds ----
pub const ORACLE_CONFIG_SEED: &[u8] = b"oracle_config";
pub const FEED_SEED: &[u8] = b"feed";

// ---- Versions ----
/// Every account starts at version 1; instructions refuse any other value.
pub const ACCOUNT_VERSION: u8 = 1;

// ---- Fixed array bounds ----
/// Closed hours kept in a feed's premium ring. Hour `h` (unix seconds, a
/// multiple of 3600) lives in slot `(h / 3600) mod PREMIUM_RING_HOURS`, so a
/// funding crank up to 47 hours behind still finds each hour's own premium.
pub const PREMIUM_RING_HOURS: usize = 48;

// ---- Bounds ----
/// Lowest feed exponent this program accepts; positive exponents are never
/// needed for USD prices held in a u64. A finer exponent buys precision at the
/// cost of range (a u64 at -18 holds at most about 18.4 units). Vega itself
/// reads only feeds with exponent -6 (6-decimal USD) and refuses any other,
/// so every feed a Vega market or collateral asset names must be created
/// with expo -6.
pub const MIN_EXPO: i8 = -18;
pub const MAX_EXPO: i8 = 0;
/// Largest `max_step_bps`: a 100% step per window.
pub const MAX_STEP_BPS: u16 = 10_000;
/// Largest `stale_reset_s` of a feed with the step bound on: one day. A Vega
/// market's feed is fixed when the market is listed and a feed's step bound
/// is fixed at `init_feed`, so this caps how long a tight step bound can
/// refuse a real price move (every publish past the bound fails until the
/// stored value is older than the reset) before the next publish may jump
/// to the real price.
pub const MAX_STALE_RESET_S: u32 = 86_400;

// ---- Scales ----
/// Fixed-point scale of `HourPremium::premium_avg`: millionths, 1,000,000 =
/// 100%. The same scale as Vega's funding premium and rate.
pub const PREMIUM_SCALE: i64 = 1_000_000;
pub const SECONDS_PER_HOUR: i64 = 3_600;
pub const BPS_DENOMINATOR: u128 = 10_000;

// ---- Publish-time bound ----
/// Largest allowed `publish_ts - now`, in seconds. A post-dated price would
/// read as fresh until the clock caught up, so a publish further ahead is
/// refused. This only bounds what is stored: Vega is stricter and refuses a
/// market index or mark stamped after its own clock (a collateral price
/// stamped ahead counts 0), so publishers must stamp no later than cluster
/// time.
pub const MAX_SKEW_S: i64 = 5;
