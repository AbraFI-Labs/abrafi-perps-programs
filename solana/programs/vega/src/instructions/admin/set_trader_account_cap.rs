//! `set_trader_account_cap`: the config authority sets how many trader
//! accounts a wallet may open, from 1 to `MAX_TRADER_ACCOUNT_CAP`, raising or
//! lowering it. Lowering it only stops new accounts at the indices it no
//! longer covers: accounts already created there keep working, and the cap's
//! peak (`trader_account_cap_peak`) records every index that may hold one.
//! It moves no money, so it is not paused.
use crate::constants::VEGA_STATE_SEED;
use crate::{
    errors::{SettlementError, VegaError},
    events::TraderAccountCapSet,
    state::{config::*, VegaState},
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
pub struct SetTraderAccountCap<'info> {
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

/// Refuses a value that is not a change (a replayed or duplicate proposal
/// fails instead of emitting a no-op), then zero (no wallet could open an
/// account), then one above the compiled maximum.
pub(crate) fn check_trader_account_cap(current: u16, new_cap: u16) -> Result<()> {
    require!(
        new_cap != current,
        SettlementError::TraderAccountCapUnchanged
    );
    require!(new_cap != 0, SettlementError::TraderAccountCapZero);
    require!(
        new_cap <= MAX_TRADER_ACCOUNT_CAP,
        SettlementError::TraderAccountCapAboveMax
    );
    Ok(())
}

pub fn set_trader_account_cap(ctx: Context<SetTraderAccountCap>, new_cap: u16) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let config = &mut ctx.accounts.config;
    let old = config.trader_account_cap;
    check_trader_account_cap(old, new_cap)?;
    config.trader_account_cap = new_cap;
    // The peak only rises: accounts created under a higher cap still exist
    // after a decrease.
    config.trader_account_cap_peak = config.trader_account_cap_peak.max(new_cap);
    emit!(TraderAccountCapSet {
        config: config.key(),
        old,
        new: new_cap,
        authority: ctx.accounts.authority.key()
    });
    Ok(())
}

#[cfg(test)]
mod tests;
