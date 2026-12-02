use anchor_lang::prelude::*;

use super::emit_line_accrual;
use crate::constants::{CONFIG_SEED, DEBT_POOL_SEED, SETTLEMENT_DECIMALS};
use crate::errors::LiquidityError;
use crate::events::DebtPoolFunded;
use crate::state::{DebtPool, LiquidityConfig};
use crate::token::{load_token_account, transfer_checked_exact};

#[derive(Accounts)]
pub struct FundDebtPool<'info> {
    #[account(
        seeds = [CONFIG_SEED],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, LiquidityConfig>>,

    /// Signs the transfer out of `source` (its owner or delegate).
    #[account(address = config.treasury @ LiquidityError::Unauthorized)]
    pub treasury: Signer<'info>,

    #[account(
        mut,
        seeds = [DEBT_POOL_SEED, config.settlement_mint.as_ref()],
        bump = debt_pool.bump,
        has_one = config @ LiquidityError::InvalidDebtPool,
    )]
    pub debt_pool: Box<Account<'info, DebtPool>>,

    /// CHECK: the pool's own vault (address bound to the pool).
    #[account(
        mut,
        address = debt_pool.vault @ LiquidityError::InvalidDebtPool,
    )]
    pub pool_vault: UncheckedAccount<'info>,

    /// CHECK: a USDaf token account the treasury may spend from; checked by
    /// `token::load_token_account`. The token program checks the authority.
    #[account(mut)]
    pub source: UncheckedAccount<'info>,

    /// CHECK: the configured settlement mint.
    #[account(address = config.settlement_mint @ LiquidityError::InvalidMint)]
    pub settlement_mint: UncheckedAccount<'info>,

    /// CHECK: the configured token program of the settlement mint.
    #[account(
        address = config.settlement_token_program @ LiquidityError::InvalidTokenProgram,
        executable,
    )]
    pub token_program: UncheckedAccount<'info>,
}

/// The treasury adds `amount` of lendable cash. Accrues first at the old
/// cash, so new cash never lowers the rate for time already passed.
pub fn fund_debt_pool_handler(ctx: Context<FundDebtPool>, amount: u64) -> Result<()> {
    let a = ctx.accounts;
    a.config.require_debt_open()?;
    require!(amount > 0, LiquidityError::ZeroAmount);
    require_keys_neq!(
        a.source.key(),
        a.pool_vault.key(),
        LiquidityError::DuplicateAccount
    );
    let (token_program, mint) = (a.config.settlement_token_program, a.config.settlement_mint);
    load_token_account(&a.source.to_account_info(), &token_program, &mint)?;
    load_token_account(&a.pool_vault.to_account_info(), &token_program, &mint)?;

    let now = Clock::get()?.unix_timestamp;
    let (accrual, fee_accrual) = a.debt_pool.accrue_line(now, &a.config)?;
    emit_line_accrual(a.debt_pool.key(), &accrual, &fee_accrual, now);

    transfer_checked_exact(
        &a.token_program.to_account_info(),
        &a.source.to_account_info(),
        &a.settlement_mint.to_account_info(),
        &a.pool_vault.to_account_info(),
        &a.treasury.to_account_info(),
        amount,
        SETTLEMENT_DECIMALS,
        &[],
    )?;
    a.debt_pool.record_fund(amount)?;

    emit!(DebtPoolFunded {
        pool: a.debt_pool.key(),
        amount,
        cash_after: a.debt_pool.cash,
        total_debt_after: a.debt_pool.total_debt()?,
        ts: now,
    });
    Ok(())
}
