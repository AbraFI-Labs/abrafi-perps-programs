use anchor_lang::prelude::*;

use super::emit_line_accrual;
use crate::constants::{CONFIG_SEED, DEBT_POOL_SEED};
use crate::errors::LiquidityError;
use crate::state::{DebtPool, LiquidityConfig};

#[derive(Accounts)]
pub struct AccrueInterest<'info> {
    #[account(
        seeds = [CONFIG_SEED],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, LiquidityConfig>>,

    #[account(
        mut,
        seeds = [DEBT_POOL_SEED, config.settlement_mint.as_ref()],
        bump = debt_pool.bump,
        has_one = config @ LiquidityError::InvalidDebtPool,
    )]
    pub debt_pool: Box<Account<'info, DebtPool>>,
}

/// Brings the pool's rate and reservation-fee accumulators up to now. Anyone
/// may call it, at any time: it moves no money and only records interest and
/// fee already owed at the rates in force (the same bookkeeping
/// `set_debt_params` and `set_line_params` do). While the debt pool is paused
/// (`LiquidityConfig::interest_paused`) both rates are 0: the accumulators
/// stay and only the checkpoints move to now.
pub fn accrue_interest_handler(ctx: Context<AccrueInterest>) -> Result<()> {
    let now = Clock::get()?.unix_timestamp;
    let (a, f) = ctx
        .accounts
        .debt_pool
        .accrue_line(now, &ctx.accounts.config)?;
    emit_line_accrual(ctx.accounts.debt_pool.key(), &a, &f, now);
    Ok(())
}
