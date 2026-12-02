//! Pure calculations: the optional step bound and the premium ring slot.
//! Unit tests in `math/tests.rs`.

use crate::constants::{BPS_DENOMINATOR, PREMIUM_RING_HOURS, SECONDS_PER_HOUR};

/// A feed's step-bound parameters, fixed at `init_feed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StepBound {
    /// 0 disables the bound.
    pub max_step_bps: u16,
    pub step_window_s: u32,
    pub stale_reset_s: u32,
}

/// How a publish fared against the step bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepCheck {
    /// `max_step_bps == 0`.
    Disabled,
    /// Nothing stored yet (stored value 0): the first publish is unbounded.
    FirstPublish,
    /// The stored value is older than `stale_reset_s`.
    StaleReset,
    /// Within the allowance.
    Within,
    /// Over the allowance.
    Exceeded,
}

/// Largest allowed `|new - stored|` for ONE publish:
/// `stored * max_step_bps * max(1, elapsed_s / step_window_s) / 10_000`.
/// It is measured against the last stored value, so consecutive publishes
/// compound (two +1% steps make +2.01%): the bound caps the speed of a move,
/// not its total.
///
/// Rounding: both divisions round down (whole windows only, and the bps
/// fraction floored), so the allowance never exceeds the exact value; a
/// publisher that hits the floor publishes the remainder on its next update.
/// `None` when `step_window_s` is 0 or the product overflows u128.
pub fn allowed_step(
    stored: u64,
    max_step_bps: u16,
    elapsed_s: u64,
    step_window_s: u32,
) -> Option<u128> {
    let windows = elapsed_s.checked_div(u64::from(step_window_s))?.max(1);
    (stored as u128)
        .checked_mul(u128::from(max_step_bps))?
        .checked_mul(u128::from(windows))?
        .checked_div(BPS_DENOMINATOR)
}

/// Applies the step bound to one publish of `new` over the last stored value
/// `stored`, `elapsed_s` seconds (chain time) after the stored publish. The bypass is strict: a stored value
/// exactly `stale_reset_s` old is still bounded. `None` on overflow, which
/// cannot happen when the bypass applies first, because `elapsed_s` is then
/// at most `u32::MAX` and the product at most 2^112.
pub fn check_step(stored: u64, new: u64, elapsed_s: u64, bound: StepBound) -> Option<StepCheck> {
    if bound.max_step_bps == 0 {
        return Some(StepCheck::Disabled);
    }
    if stored == 0 {
        return Some(StepCheck::FirstPublish);
    }
    if elapsed_s > u64::from(bound.stale_reset_s) {
        return Some(StepCheck::StaleReset);
    }
    let allowed = allowed_step(stored, bound.max_step_bps, elapsed_s, bound.step_window_s)?;
    let step = u128::from(new.abs_diff(stored));
    Some(if step <= allowed {
        StepCheck::Within
    } else {
        StepCheck::Exceeded
    })
}

/// Whether `hour_ts` is the start of a whole hour.
pub fn is_whole_hour(hour_ts: i64) -> bool {
    hour_ts.rem_euclid(SECONDS_PER_HOUR) == 0
}

/// Ring slot of a whole hour: `(hour_ts / 3600) mod 48`, Euclidean so a
/// negative input still maps into the ring (the instruction refuses it
/// earlier anyway).
pub fn premium_slot(hour_ts: i64) -> usize {
    hour_ts
        .div_euclid(SECONDS_PER_HOUR)
        .rem_euclid(PREMIUM_RING_HOURS as i64) as usize
}

#[cfg(test)]
mod tests;
