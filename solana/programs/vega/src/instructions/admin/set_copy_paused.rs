//! `set_copy_paused`: stop or resume copy execution on its own, without
//! pausing manual trading. Off on a new root.
use crate::constants::VEGA_STATE_SEED;
use crate::{
    errors::VegaError,
    events::CopyPausedSet,
    state::{config::*, VegaState},
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
pub struct SetCopyPaused<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    #[account(constraint = authority.key() == vega_state.authority @ VegaError::Unauthorized)]
    pub authority: Signer<'info>,
}

pub fn set_copy_paused(ctx: Context<SetCopyPaused>, paused: bool) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let config = &mut ctx.accounts.config;
    let old = config.copy_paused;
    config.copy_paused = paused;
    emit!(CopyPausedSet {
        config: config.key(),
        old,
        new: paused,
        authority: ctx.accounts.authority.key()
    });
    Ok(())
}
