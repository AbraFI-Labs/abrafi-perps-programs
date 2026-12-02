use anchor_lang::prelude::*;

use crate::constants::{
    ACCOUNT_VERSION, FEED_SEED, MAX_EXPO, MAX_STALE_RESET_S, MAX_STEP_BPS, MIN_EXPO,
    ORACLE_CONFIG_SEED,
};
use crate::errors::OracleError;
use crate::events::FeedInitialized;
use crate::state::{OracleConfig, PremiumRing, PriceFeed};

#[derive(Accounts)]
#[instruction(feed_id: [u8; 32])]
pub struct InitFeed<'info> {
    /// The oracle admin.
    #[account(address = oracle_config.admin @ OracleError::UnauthorizedOracleAdmin)]
    pub admin: Signer<'info>,

    /// Pays the feed's rent.
    #[account(mut)]
    pub payer: Signer<'info>,

    #[account(
        seeds = [ORACLE_CONFIG_SEED],
        bump = oracle_config.bump,
        constraint = oracle_config.version == ACCOUNT_VERSION
            @ OracleError::UnsupportedAccountVersion,
    )]
    pub oracle_config: Account<'info, OracleConfig>,

    /// The new feed; `init` refuses an existing `feed_id`.
    #[account(
        init,
        payer = payer,
        space = PriceFeed::LEN,
        seeds = [FEED_SEED, feed_id.as_ref()],
        bump,
    )]
    pub price_feed: Box<Account<'info, PriceFeed>>,

    pub system_program: Program<'info, System>,
}

/// Creates a feed with no price (unusable until the first publish) and an
/// empty premium ring. The exponent and the step bound are fixed here: there
/// is no feed-config instruction, and a Vega market's feed is fixed when the
/// market is listed, so a wrong value stays for every market that names the
/// feed (a new feed serves only markets listed after it). The step bound
/// limits each publish against the last stored value of the same field, so
/// consecutive publishes compound; its reset is capped at
/// `MAX_STALE_RESET_S`, so it can never stop a real move for longer.
#[allow(clippy::too_many_arguments)]
pub fn init_feed_handler(
    ctx: Context<InitFeed>,
    feed_id: [u8; 32],
    publisher: Pubkey,
    expo: i8,
    twap_window_s: u32,
    max_step_bps: u16,
    step_window_s: u32,
    stale_reset_s: u32,
) -> Result<()> {
    require!(
        publisher != Pubkey::default(),
        OracleError::InvalidParameter
    );
    // A price publisher must never hold configuration powers.
    require!(
        !ctx.accounts.oracle_config.is_admin_or_pending(&publisher),
        OracleError::PublisherIsAdmin
    );
    require!(
        (MIN_EXPO..=MAX_EXPO).contains(&expo),
        OracleError::InvalidParameter
    );
    require!(twap_window_s > 0, OracleError::InvalidParameter);
    require!(max_step_bps <= MAX_STEP_BPS, OracleError::InvalidParameter);
    if max_step_bps > 0 {
        // A reset shorter than one window would let every publish after a
        // pause of one window skip the bound.
        require!(
            step_window_s > 0
                && stale_reset_s >= step_window_s
                && stale_reset_s <= MAX_STALE_RESET_S,
            OracleError::InvalidParameter
        );
    }
    ctx.accounts.price_feed.set_inner(PriceFeed {
        version: ACCOUNT_VERSION,
        feed_id,
        publisher,
        pending_publisher: Pubkey::default(),
        nomination_epoch: ctx.accounts.oracle_config.admin_epoch,
        price: 0,
        conf: 0,
        expo,
        publish_ts: 0,
        publish_slot: 0,
        mark: 0,
        twap: 0,
        mark_publish_ts: 0,
        twap_window_s,
        source_count: 0,
        premiums: PremiumRing::default(),
        max_step_bps,
        step_window_s,
        stale_reset_s,
        bump: ctx.bumps.price_feed,
    });
    emit!(FeedInitialized { feed_id, publisher });
    Ok(())
}
