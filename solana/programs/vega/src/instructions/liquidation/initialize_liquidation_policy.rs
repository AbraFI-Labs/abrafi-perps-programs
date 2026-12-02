//! `initialize_liquidation_policy`: the config authority creates the pool's
//! liquidation policy, disabled and with no markets, at the design defaults.
use crate::constants::{CASH_POOL_SEED, LIQUIDATION_POLICY_SEED, VEGA_STATE_SEED};
use crate::{
    errors::LiquidationError,
    events::LiquidationPolicyChanged,
    state::{funding::CashPool, LiquidationPolicy, VegaState},
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct InitializeLiquidationPolicy<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    /// The policy's pool, read only.
    #[account(
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        init,
        payer = payer,
        space = LiquidationPolicy::LEN,
        seeds = [LIQUIDATION_POLICY_SEED, vega_state.key().as_ref(), pool.key().as_ref()],
        bump,
    )]
    pub policy: Box<Account<'info, LiquidationPolicy>>,
    #[account(
        constraint = authority.key() == vega_state.authority @ LiquidationError::WrongAuthority,
    )]
    pub authority: Signer<'info>,
    #[account(mut)]
    pub payer: Signer<'info>,
    pub system_program: Program<'info, System>,
}

/// One-time creation; `init` refuses a second call.
pub fn initialize_liquidation_policy(
    ctx: Context<InitializeLiquidationPolicy>,
    epoch: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    a.pool.require_binding(epoch, &a.vega_state.key())?;
    let policy = LiquidationPolicy::new(a.vega_state.key(), a.pool.key(), ctx.bumps.policy);
    a.policy.set_inner(policy);
    emit!(LiquidationPolicyChanged {
        policy: a.policy.key(),
        pool: a.pool.key(),
        revision: 0,
        kind: u8::MAX,
        market: Pubkey::default(),
        enabled: false,
        pause_bits: 0,
        signer: a.authority.key(),
    });
    Ok(())
}
