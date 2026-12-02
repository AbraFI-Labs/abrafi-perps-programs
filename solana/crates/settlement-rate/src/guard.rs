//! The rate reading and the guard that bounds it.
//!
//! - `read = floor((balance + O) × 10^9 / (supply + O))`, `O` the staking
//!   program's virtual offset: exactly the price at which the staking
//!   program redeems a share (`utils.rs` `convert_to_assets`). A reading is
//!   **Broken** when the supply or the balance is 0 (the offset keeps the
//!   formula defined, but neither describes a working sUSDaf: Vega itself
//!   holds shares), or when it is 0 or does not fit a `u64`.
//! - `floor = ceil(anchor × (10,000 − max_drop_bps) / 10,000)`, rounded up
//!   so a borderline reading is the Alarm one. `read < floor` is **Alarm**:
//!   the rate is the reading (lower, conservative); trading paths refuse.
//! - Otherwise **Valid**: the rate is `min(read, anchor)`. A fall is used as
//!   read; a rise only once the anchor has risen.
//! - [`refresh`] raises the anchor, at most once per `min_refresh_secs`
//!   since the last refresh, to
//!   `max(anchor, min(read, anchor × (1 + step), anchor + base × growth × t / year))`,
//!   each bound rounded down. `base` is the growth base: the anchor when the
//!   growth clock was last set (binding, a lowered anchor, a raised growth
//!   setting), so the growth is a simple yearly rate of that base and does
//!   not compound across refreshes. `t` is the unused growth allowance: the
//!   time since `anchor_ts`, at most [`MAX_GROWTH_CREDIT_SECS`]. A rise
//!   spends only the allowance it used (`anchor_ts` advances by
//!   `ceil(rise × 10,000 × year / (base × growth))`, never past now), so a
//!   flat week lets a weekly lump of yield be recognised at the next refresh
//!   (still bounded by the step cap), and a stream of tiny donations cannot
//!   use up the allowance by resetting the clock on each one.
//!   It never lowers the anchor; only the config authority does, outside
//!   this module, and never below the reading.
use crate::{BPS, RATE_SCALE, YEAR_SECS};

/// The most a guard setting may hold, in basis points: `max_drop_bps` and
/// `max_step_bps` up to 100 %, and `max_growth_bps_per_year` up to 100 % a
/// year.
pub const MAX_SETTING_BPS: u16 = 10_000;

/// The most growth allowance a flat anchor accumulates: a week, the yield
/// cadence. Without a bound, months of a flat anchor would let one refresh
/// rise by the whole step cap on a jump that the growth cap should pace.
pub const MAX_GROWTH_CREDIT_SECS: u64 = 7 * 86_400;

/// Launch values approved by the owner: 25 % a year, 0.5 % a step, one hour
/// between refreshes, 1 % drop alarm.
pub const DEFAULT_MAX_GROWTH_BPS_PER_YEAR: u16 = 2_500;
pub const DEFAULT_MAX_STEP_BPS: u16 = 50;
pub const DEFAULT_MIN_REFRESH_SECS: u32 = 3_600;
pub const DEFAULT_MAX_DROP_BPS: u16 = 100;

/// The guard's four settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuardSettings {
    pub max_growth_bps_per_year: u16,
    pub max_step_bps: u16,
    pub min_refresh_secs: u32,
    pub max_drop_bps: u16,
}

impl GuardSettings {
    pub const DEFAULT: Self = Self {
        max_growth_bps_per_year: DEFAULT_MAX_GROWTH_BPS_PER_YEAR,
        max_step_bps: DEFAULT_MAX_STEP_BPS,
        min_refresh_secs: DEFAULT_MIN_REFRESH_SECS,
        max_drop_bps: DEFAULT_MAX_DROP_BPS,
    };

    /// Each basis-point setting at most [`MAX_SETTING_BPS`]. A step or growth
    /// of 0 is allowed (the anchor then never rises by a refresh), and so is
    /// a drop of 0 (any reading below the anchor is an Alarm).
    pub fn is_valid(&self) -> bool {
        self.max_growth_bps_per_year <= MAX_SETTING_BPS
            && self.max_step_bps <= MAX_SETTING_BPS
            && self.max_drop_bps <= MAX_SETTING_BPS
    }
}

/// Why a reading gives no rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Broken {
    NoSupply,
    NoBalance,
    /// The reading is 0 or does not fit a `u64`.
    OutOfRange,
    /// The anchor is unset (the rate account is not initialised).
    NoAnchor,
}

/// The reading's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RateState {
    Valid,
    /// Below the drop floor: risk-reducing paths run at the reading, every
    /// other converting path refuses.
    Alarm,
}

/// One classified reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    pub read: u64,
    pub anchor: u64,
    pub floor: u64,
    /// The rate every conversion of the instruction uses: `min(read,
    /// anchor)` when Valid, `read` in Alarm.
    pub rate: u64,
    pub state: RateState,
}

/// `floor((balance + offset) × 10^9 / (supply + offset))`, or why there is
/// none. Every intermediate fits a `u128`: `(u64::MAX + offset) × 10^9`.
pub fn read_rate(balance: u64, supply: u64, offset: u64) -> Result<u64, Broken> {
    if supply == 0 {
        return Err(Broken::NoSupply);
    }
    if balance == 0 {
        return Err(Broken::NoBalance);
    }
    let assets = u128::from(balance) + u128::from(offset);
    let shares = u128::from(supply) + u128::from(offset);
    let rate = assets * u128::from(RATE_SCALE) / shares;
    match u64::try_from(rate) {
        Ok(r) if r > 0 => Ok(r),
        _ => Err(Broken::OutOfRange),
    }
}

/// The lowest Valid reading for `anchor`: `ceil(anchor × (10,000 −
/// max_drop_bps) / 10,000)`. A drop above 10,000 counts as 10,000 (floor 0).
pub fn drop_floor(anchor: u64, max_drop_bps: u16) -> u64 {
    let keep = BPS.saturating_sub(u64::from(max_drop_bps));
    let num = u128::from(anchor) * u128::from(keep);
    // At most `anchor`, so it fits a u64.
    num.div_ceil(u128::from(BPS)) as u64
}

/// Classifies a reading against the anchor.
pub fn classify(read: u64, anchor: u64, max_drop_bps: u16) -> Result<Reading, Broken> {
    if anchor == 0 {
        return Err(Broken::NoAnchor);
    }
    if read == 0 {
        return Err(Broken::OutOfRange);
    }
    let floor = drop_floor(anchor, max_drop_bps);
    let (rate, state) = if read < floor {
        (read, RateState::Alarm)
    } else {
        (read.min(anchor), RateState::Valid)
    };
    Ok(Reading {
        read,
        anchor,
        floor,
        rate,
        state,
    })
}

/// The whole read: the rate from the balance and supply, classified.
pub fn reading(
    balance: u64,
    supply: u64,
    offset: u64,
    anchor: u64,
    max_drop_bps: u16,
) -> Result<Reading, Broken> {
    classify(read_rate(balance, supply, offset)?, anchor, max_drop_bps)
}

/// Why a refresh is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefreshError {
    /// The anchor is unset.
    NoAnchor,
    /// The clock is before the anchor's or the last refresh's time.
    ClockBehind,
    /// Less than `min_refresh_secs` since the last refresh.
    TooSoon,
}

/// What a refresh found and did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refresh {
    pub reading: Reading,
    pub anchor_before: u64,
    pub anchor_after: u64,
    /// The anchor's time after the refresh: `now` when it moved, the old
    /// time otherwise.
    pub anchor_ts_after: i64,
}

/// `floor(anchor × (10,000 + step) / 10,000)`; fits a `u128`.
fn step_cap(anchor: u64, max_step_bps: u16) -> u128 {
    u128::from(anchor) * u128::from(BPS + u64::from(max_step_bps)) / u128::from(BPS)
}

/// `anchor + floor(base × growth × elapsed / (10,000 × year))`. When the
/// product does not fit a `u128` (an elapsed time of many years) the growth
/// bound is unbounded: the step cap, at most 100 %, then binds.
fn growth_cap(anchor: u64, base: u64, growth_bps: u16, elapsed: u64) -> u128 {
    match u128::from(base)
        .checked_mul(u128::from(growth_bps))
        .and_then(|x| x.checked_mul(u128::from(elapsed)))
    {
        Some(num) => u128::from(anchor) + num / (u128::from(BPS) * u128::from(YEAR_SECS)),
        None => u128::MAX,
    }
}

/// Raises the anchor toward the reading at `now`; see the module doc.
/// `last_refresh_ts` is the time of the last refresh (or of the binding).
/// In Alarm the anchor is unchanged.
pub fn refresh(
    read: u64,
    anchor: u64,
    growth_base: u64,
    anchor_ts: i64,
    last_refresh_ts: i64,
    settings: &GuardSettings,
    now: i64,
) -> Result<Refresh, RefreshError> {
    if anchor == 0 {
        return Err(RefreshError::NoAnchor);
    }
    if now < anchor_ts || now < last_refresh_ts {
        return Err(RefreshError::ClockBehind);
    }
    // Both differences are non-negative and fit: now ≥ each time.
    let since_refresh = now.abs_diff(last_refresh_ts);
    if since_refresh < u64::from(settings.min_refresh_secs) {
        return Err(RefreshError::TooSoon);
    }
    let reading =
        classify(read, anchor, settings.max_drop_bps).map_err(|_| RefreshError::NoAnchor)?;
    // The growth is linear in a fixed base, not compounded on each rise.
    let base = if growth_base == 0 {
        anchor
    } else {
        growth_base
    };
    let mut anchor_after = anchor;
    let mut anchor_ts_after = anchor_ts;
    if reading.state == RateState::Valid {
        // The allowance starts at `anchor_ts`, but never more than a week back.
        let credit_start = credit_start(anchor_ts, now);
        let elapsed = now.abs_diff(credit_start);
        let raised = u128::from(read)
            .min(step_cap(anchor, settings.max_step_bps))
            .min(growth_cap(
                anchor,
                base,
                settings.max_growth_bps_per_year,
                elapsed,
            ));
        // `raised` ≤ `read`, a u64.
        anchor_after = anchor.max(raised as u64);
        if anchor_after > anchor {
            let used = growth_secs_used(
                base,
                anchor_after - anchor,
                settings.max_growth_bps_per_year,
            );
            anchor_ts_after = credit_start.saturating_add_unsigned(used).min(now);
        }
    }
    Ok(Refresh {
        reading,
        anchor_before: anchor,
        anchor_after,
        anchor_ts_after,
    })
}

/// `max(anchor_ts, now − MAX_GROWTH_CREDIT_SECS)`.
fn credit_start(anchor_ts: i64, now: i64) -> i64 {
    anchor_ts.max(now.saturating_sub_unsigned(MAX_GROWTH_CREDIT_SECS))
}

/// Seconds of growth allowance a rise of `rise` spends at a growth of
/// `growth_bps` a year of `base`: `ceil(rise × 10,000 × year / (base × growth_bps))`, rounded up so the
/// allowance left never exceeds what the cap would grant. A growth of 0
/// allows no rise, so it is never called with 0; it then spends nothing.
fn growth_secs_used(base: u64, rise: u64, growth_bps: u16) -> u64 {
    let den = u128::from(base) * u128::from(growth_bps);
    if den == 0 {
        return 0;
    }
    // rise < 2^64 and BPS × YEAR < 2^39: the product fits a u128.
    let num = u128::from(rise) * u128::from(BPS) * u128::from(YEAR_SECS);
    u64::try_from(num.div_ceil(den)).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests;
