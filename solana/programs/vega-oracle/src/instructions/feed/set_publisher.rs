use anchor_lang::prelude::*;

use crate::constants::{ACCOUNT_VERSION, FEED_SEED, ORACLE_CONFIG_SEED};
use crate::errors::OracleError;
use crate::events::{PublisherProposed, PublisherRotated};
use crate::state::{OracleConfig, PriceFeed};

/// The two steps of a publisher rotation.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublisherAction {
    /// Admin nominates a new publisher; `Pubkey::default()` cancels.
    Propose(Pubkey),
    /// The nominee takes over.
    Accept,
}

#[derive(Accounts)]
pub struct SetPublisher<'info> {
    /// The admin for `Propose`, the nominee for `Accept`.
    pub signer: Signer<'info>,

    #[account(
        seeds = [ORACLE_CONFIG_SEED],
        bump = oracle_config.bump,
        constraint = oracle_config.version == ACCOUNT_VERSION
            @ OracleError::UnsupportedAccountVersion,
    )]
    pub oracle_config: Account<'info, OracleConfig>,

    #[account(
        mut,
        seeds = [FEED_SEED, price_feed.feed_id.as_ref()],
        bump = price_feed.bump,
        constraint = price_feed.version == ACCOUNT_VERSION
            @ OracleError::UnsupportedAccountVersion,
    )]
    pub price_feed: Box<Account<'info, PriceFeed>>,
}

pub fn set_publisher_handler(ctx: Context<SetPublisher>, action: PublisherAction) -> Result<()> {
    let signer = ctx.accounts.signer.key();
    let feed = &mut ctx.accounts.price_feed;
    match action {
        PublisherAction::Propose(proposed) => {
            require!(
                signer == ctx.accounts.oracle_config.admin,
                OracleError::UnauthorizedOracleAdmin
            );
            // A price publisher must never hold configuration powers.
            require!(
                !ctx.accounts.oracle_config.is_admin_or_pending(&proposed),
                OracleError::PublisherIsAdmin
            );
            feed.pending_publisher = proposed;
            feed.nomination_epoch = ctx.accounts.oracle_config.admin_epoch;
            emit!(PublisherProposed {
                feed_id: feed.feed_id,
                current: feed.publisher,
                proposed,
            });
        }
        PublisherAction::Accept => {
            let pending = feed.pending_publisher;
            require!(
                pending != Pubkey::default() && signer == pending,
                OracleError::UnauthorizedNominee
            );
            // Checked again here: the nominee may have become, or been
            // proposed as, the admin since the proposal.
            require!(
                !ctx.accounts.oracle_config.is_admin_or_pending(&pending),
                OracleError::PublisherIsAdmin
            );
            require!(
                feed.nomination_epoch == ctx.accounts.oracle_config.admin_epoch,
                OracleError::StaleNomination
            );
            let old_publisher = feed.publisher;
            feed.publisher = pending;
            feed.pending_publisher = Pubkey::default();
            emit!(PublisherRotated {
                feed_id: feed.feed_id,
                old_publisher,
                new_publisher: pending,
            });
        }
    }
    Ok(())
}
