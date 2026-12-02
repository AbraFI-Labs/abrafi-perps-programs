//! `pause`: switch one of Vega's pauses on, signed by the pause key or the
//! config authority. There is no way to switch one off here: lifting a pause
//! stays with the config authority's own setters (`set_funding_pauses`,
//! `set_funding_root_paused`, `set_copy_paused`), behind its time lock, so a
//! leaked pause key can stop the protocol but never restart it.
use crate::constants::VEGA_STATE_SEED;
use crate::{
    errors::SettlementError,
    events::ProtocolPauseSet,
    instructions::admin::clearing_funding_state::FundingAdmissionError,
    state::{config::*, VegaState},
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
pub struct Pause<'info> {
    #[account(
        mut,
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
    pub authority: Signer<'info>,
}

/// Whether `signer` may pause: the config authority always, the pause key
/// only once one is set. Returns whether it signed as the pause key.
pub(crate) fn pause_signer(
    signer: &Pubkey,
    authority: &Pubkey,
    pause_key: &Pubkey,
) -> Option<bool> {
    if signer == authority {
        Some(false)
    } else if *pause_key != Pubkey::default() && signer == pause_key {
        Some(true)
    } else {
        None
    }
}

/// Never gated by a pause: an operator must be able to add a pause while
/// another is already set, and a second operator racing the first gets the
/// same result (an already-set flag is accepted and reported unchanged).
pub fn pause(ctx: Context<Pause>, scope: ProtocolPauseScope) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    require!(
        ctx.remaining_accounts.is_empty(),
        FundingAdmissionError::Binding
    );
    let by = ctx.accounts.authority.key();
    let Some(by_pause_key) = pause_signer(
        &by,
        &ctx.accounts.vega_state.authority,
        &ctx.accounts.config.pause_authority,
    ) else {
        return err!(SettlementError::NotPauseAuthority);
    };
    let a = ctx.accounts;
    let flag = match scope {
        ProtocolPauseScope::Global => &mut a.vega_state.global_pause,
        ProtocolPauseScope::Soft => &mut a.vega_state.paused,
        ProtocolPauseScope::Copy => &mut a.config.copy_paused,
    };
    let old = *flag;
    *flag = true;
    emit!(ProtocolPauseSet {
        scope,
        old,
        new: true,
        by,
        by_pause_key,
        slot: Clock::get()?.slot,
    });
    Ok(())
}

#[cfg(test)]
mod tests;
