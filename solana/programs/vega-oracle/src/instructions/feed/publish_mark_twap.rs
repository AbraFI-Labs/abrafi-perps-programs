use anchor_lang::prelude::*;

use crate::constants::{ACCOUNT_VERSION, FEED_SEED, ORACLE_CONFIG_SEED, SECONDS_PER_HOUR};
use crate::errors::OracleError;
use crate::events::{MarkPublished, PremiumPublished};
use crate::math;
use crate::state::{HourPremium, OracleConfig, PriceFeed};

use super::{check_publish_ts, require_step_within_bound};

/// A closed hour's premium, published once per hour with the mark.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct PremiumInput {
    /// Hour average of `p = (mark - index) / index`, in millionths
    /// (1,000,000 = 100%, `PREMIUM_SCALE`). 0 when `skipped`.
    pub premium_avg: i64,
    /// Samples behind `premium_avg`: > 0 unless `skipped`, then 0.
    pub premium_samples: u16,
    /// Start of the hour, unix seconds; a multiple of 3600. The hour must
    /// have closed by the cluster clock.
    pub premium_hour_ts: i64,
    /// Set only for an hour the engine could not compute.
    pub skipped: bool,
}

#[derive(Accounts)]
pub struct PublishMarkTwap<'info> {
    /// The feed's publisher.
    #[account(address = price_feed.publisher @ OracleError::UnauthorizedPublisher)]
    pub publisher: Signer<'info>,

    #[account(
        mut,
        seeds = [FEED_SEED, price_feed.feed_id.as_ref()],
        bump = price_feed.bump,
        constraint = price_feed.version == ACCOUNT_VERSION
            @ OracleError::UnsupportedAccountVersion,
    )]
    pub price_feed: Box<Account<'info, PriceFeed>>,

    /// Read so a publisher that is, or is about to become, the admin is
    /// refused at use time, not only when it was appointed.
    #[account(
        seeds = [ORACLE_CONFIG_SEED],
        bump = oracle_config.bump,
        constraint = oracle_config.version == ACCOUNT_VERSION
            @ OracleError::UnsupportedAccountVersion,
    )]
    pub oracle_config: Account<'info, OracleConfig>,
}

/// Publishes the mark and TWAP and, once per hour, the closed hour's
/// premium. `publish_ts` must be strictly after `mark_publish_ts` (the index
/// timestamp is neither checked nor moved). The step bound applies to the
/// mark against the stored mark and to the TWAP against the stored TWAP, both
/// over the time since `mark_publish_ts`: Vega values positions at the TWAP,
/// so the TWAP needs the same protection as the mark.
pub fn publish_mark_twap_handler(
    ctx: Context<PublishMarkTwap>,
    mark: u64,
    twap: u64,
    publish_ts: i64,
    premium: Option<PremiumInput>,
) -> Result<()> {
    require!(mark > 0 && twap > 0, OracleError::InvalidParameter);
    require!(
        !ctx.accounts
            .oracle_config
            .is_admin_or_pending(&ctx.accounts.publisher.key()),
        OracleError::PublisherIsAdmin
    );
    let clock = Clock::get()?;
    let feed = &mut ctx.accounts.price_feed;
    let elapsed = check_publish_ts(feed.mark_publish_ts, publish_ts, clock.unix_timestamp)?;
    require_step_within_bound(feed, feed.mark, mark, elapsed)?;
    require_step_within_bound(feed, feed.twap, twap, elapsed)?;
    if let Some(p) = premium {
        require!(
            math::is_whole_hour(p.premium_hour_ts),
            OracleError::InvalidParameter
        );
        // Only an hour closed by chain time: one still open (or in the
        // future) would also block every earlier hour through the "strictly
        // after" rule, and the publisher's own stamp may run ahead.
        let hour_end = p
            .premium_hour_ts
            .checked_add(SECONDS_PER_HOUR)
            .ok_or(OracleError::MathOverflow)?;
        require!(
            hour_end <= clock.unix_timestamp,
            OracleError::InvalidParameter
        );
        // A coherent record: a skipped hour has no samples and no premium; a
        // computed hour has at least one sample. This is not a minimum-sample
        // rule; the oracle sets no other threshold.
        if p.skipped {
            require!(
                p.premium_samples == 0 && p.premium_avg == 0,
                OracleError::InvalidParameter
            );
        } else {
            require!(p.premium_samples > 0, OracleError::InvalidParameter);
        }
        // Strictly after the last hour written, so a replayed or reordered
        // hour can never overwrite a newer one in the ring. An empty ring
        // reads as hour 0, which also refuses hour 0 and negative hours.
        require!(
            p.premium_hour_ts > feed.last_premium_hour_ts(),
            OracleError::PremiumHourNotAfterLast
        );
    }

    feed.mark = mark;
    feed.twap = twap;
    feed.mark_publish_ts = publish_ts;
    emit!(MarkPublished {
        feed_id: feed.feed_id,
        mark,
        twap,
        ts: publish_ts,
    });
    if let Some(p) = premium {
        feed.premiums.0[math::premium_slot(p.premium_hour_ts)] = HourPremium {
            hour_ts: p.premium_hour_ts,
            premium_avg: p.premium_avg,
            samples: p.premium_samples,
            skipped: p.skipped,
        };
        emit!(PremiumPublished {
            feed_id: feed.feed_id,
            hour_ts: p.premium_hour_ts,
            premium_avg: p.premium_avg,
            samples: p.premium_samples,
            skipped: p.skipped,
        });
    }
    Ok(())
}
