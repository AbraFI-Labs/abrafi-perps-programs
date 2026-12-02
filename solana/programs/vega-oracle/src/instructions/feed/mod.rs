pub mod init_feed;
pub mod publish_mark_twap;
pub mod publish_price;
pub mod set_publisher;

pub use init_feed::*;
pub use publish_mark_twap::*;
pub use publish_price::*;
pub use set_publisher::*;

use anchor_lang::prelude::*;

use crate::constants::MAX_SKEW_S;
use crate::errors::OracleError;
use crate::math::{self, StepBound, StepCheck};
use crate::state::PriceFeed;

/// The time checks of both publishes, each against its own value's stored
/// timestamp (`publish_ts` for the index, `mark_publish_ts` for the mark):
/// strictly after it, and at most `MAX_SKEW_S` ahead of the cluster clock.
///
/// Returns the step bound's elapsed time, `max(0, min(publish_ts, now) -
/// stored_ts)`. It uses chain time, not the publisher's stamp, so stamping up
/// to `MAX_SKEW_S` ahead can neither add windows nor reach the
/// `stale_reset_s` bypass early.
pub(crate) fn check_publish_ts(stored_ts: i64, publish_ts: i64, now: i64) -> Result<u64> {
    require!(publish_ts > stored_ts, OracleError::StalePublish);
    let latest = now
        .checked_add(MAX_SKEW_S)
        .ok_or(OracleError::MathOverflow)?;
    require!(publish_ts <= latest, OracleError::PublishInFuture);
    let elapsed = publish_ts
        .min(now)
        .checked_sub(stored_ts)
        .ok_or(OracleError::MathOverflow)?
        .max(0);
    u64::try_from(elapsed).map_err(|_| error!(OracleError::MathOverflow))
}

/// Refuses a step from `stored` to `new` over the feed's step bound.
pub(crate) fn require_step_within_bound(
    feed: &PriceFeed,
    stored: u64,
    new: u64,
    elapsed_s: u64,
) -> Result<()> {
    let bound = StepBound {
        max_step_bps: feed.max_step_bps,
        step_window_s: feed.step_window_s,
        stale_reset_s: feed.stale_reset_s,
    };
    let check = math::check_step(stored, new, elapsed_s, bound).ok_or(OracleError::MathOverflow)?;
    require!(check != StepCheck::Exceeded, OracleError::DeviationTooLarge);
    Ok(())
}
