use anchor_lang::prelude::*;

use crate::constants::{ACCOUNT_VERSION, FEED_SEED, ORACLE_CONFIG_SEED};
use crate::errors::OracleError;
use crate::events::PricePublished;
use crate::state::{OracleConfig, PriceFeed};

use super::{check_publish_ts, require_step_within_bound};

#[derive(Accounts)]
pub struct PublishPrice<'info> {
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

/// Publishes the index price. Vega applies staleness and confidence at read
/// and requires at least one source; this instruction refuses only what is
/// never valid. Only the
/// index timestamp is checked and moved; the mark's is untouched.
pub fn publish_price_handler(
    ctx: Context<PublishPrice>,
    price: u64,
    conf: u64,
    expo: i8,
    publish_ts: i64,
    source_count: u8,
) -> Result<()> {
    require!(price > 0, OracleError::InvalidParameter);
    require!(source_count >= 1, OracleError::InvalidParameter);
    require!(
        !ctx.accounts
            .oracle_config
            .is_admin_or_pending(&ctx.accounts.publisher.key()),
        OracleError::PublisherIsAdmin
    );
    let clock = Clock::get()?;
    let feed = &mut ctx.accounts.price_feed;
    // The exponent is fixed at `init_feed`; it stays an argument so the
    // publisher states the units it means and a mismatch fails loudly.
    require!(expo == feed.expo, OracleError::ExpoMismatch);
    let elapsed = check_publish_ts(feed.publish_ts, publish_ts, clock.unix_timestamp)?;
    require_step_within_bound(feed, feed.price, price, elapsed)?;

    feed.price = price;
    feed.conf = conf;
    feed.publish_ts = publish_ts;
    feed.publish_slot = clock.slot;
    feed.source_count = source_count;
    emit!(PricePublished {
        feed_id: feed.feed_id,
        price,
        conf,
        ts: publish_ts,
    });
    Ok(())
}
