//! `revoke_pause_authority`: remove the pause key, and any pending proposal
//! for it, in one step signed by the config authority.
//!
//! A leaked pause key can pause the protocol again each time it is lifted.
//! This lets the config authority remove it, lift the pauses and propose a
//! fresh key in one batch, under one time lock. It exists for the pause key
//! only: removing the settler would halt settlement, so it is not a safe
//! one-step action.
use crate::constants::VEGA_STATE_SEED;
use crate::{
    errors::VegaError,
    events::RoleRotated,
    instructions::admin::clearing_funding_state::FundingAdmissionError,
    state::{config::*, VegaState},
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
pub struct RevokePauseAuthority<'info> {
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

/// Idempotent, so a batch re-sent after a partial failure does not fail
/// here. Not gated by a pause: it is the recovery path while paused.
pub fn revoke_pause_authority(ctx: Context<RevokePauseAuthority>) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    require!(
        ctx.remaining_accounts.is_empty(),
        FundingAdmissionError::Binding
    );
    let config = &mut ctx.accounts.config;
    let old = config.pause_authority;
    config.pause_authority = Pubkey::default();
    config.pending_pause = Pubkey::default();
    config.pause_proposer = Pubkey::default();
    emit!(RoleRotated {
        role: Role::Pause,
        old,
        new: Pubkey::default()
    });
    Ok(())
}
