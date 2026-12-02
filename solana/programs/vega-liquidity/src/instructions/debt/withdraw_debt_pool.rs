use anchor_lang::prelude::*;

use super::emit_line_accrual;
use crate::constants::{CONFIG_SEED, DEBT_POOL_SEED, POOL_AUTHORITY_SEED, SETTLEMENT_DECIMALS};
use crate::errors::LiquidityError;
use crate::events::DebtPoolWithdrawn;
use crate::state::{DebtPool, LiquidityConfig};
use crate::token::{load_token_account, transfer_checked_exact};

#[derive(Accounts)]
pub struct WithdrawDebtPool<'info> {
    #[account(
        seeds = [CONFIG_SEED],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, LiquidityConfig>>,

    #[account(address = config.treasury @ LiquidityError::Unauthorized)]
    pub treasury: Signer<'info>,

    #[account(
        mut,
        seeds = [DEBT_POOL_SEED, config.settlement_mint.as_ref()],
        bump = debt_pool.bump,
        has_one = config @ LiquidityError::InvalidDebtPool,
    )]
    pub debt_pool: Box<Account<'info, DebtPool>>,

    /// CHECK: data-less PDA that owns the pool vault.
    #[account(
        seeds = [POOL_AUTHORITY_SEED, debt_pool.key().as_ref()],
        bump = debt_pool.authority_bump,
    )]
    pub pool_authority: UncheckedAccount<'info>,

    /// CHECK: the pool's own vault (address bound to the pool).
    #[account(
        mut,
        address = debt_pool.vault @ LiquidityError::InvalidDebtPool,
    )]
    pub pool_vault: UncheckedAccount<'info>,

    /// CHECK: any initialised USDaf token account that is not Vega custody
    /// and not held by the pool authority; checked in the handler.
    #[account(mut)]
    pub destination: UncheckedAccount<'info>,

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

/// The treasury takes `amount` of free cash out. Lent funds and outstanding
/// debt are never withdrawable: only `cash`, after accruing.
pub fn withdraw_debt_pool_handler(ctx: Context<WithdrawDebtPool>, amount: u64) -> Result<()> {
    let a = ctx.accounts;
    a.config.require_debt_open()?;
    require!(amount > 0, LiquidityError::ZeroAmount);

    let now = Clock::get()?.unix_timestamp;
    let (accrual, fee_accrual) = a.debt_pool.accrue_line(now, &a.config)?;
    emit_line_accrual(a.debt_pool.key(), &accrual, &fee_accrual, now);
    require!(
        amount <= a.debt_pool.cash,
        LiquidityError::InsufficientPoolCash
    );
    require!(
        amount <= a.debt_pool.free_cash()?,
        LiquidityError::InsufficientFreeCash
    );

    // USDaf sent into Vega's custody would sit outside Vega's ledger, and an
    // account the pool authority owns would be stranded (it signs only for
    // the vault); both are refused.
    let (token_program, mint) = (a.config.settlement_token_program, a.config.settlement_mint);
    require_keys_neq!(
        a.destination.key(),
        a.pool_vault.key(),
        LiquidityError::InvalidDestination
    );
    require_keys_neq!(
        a.destination.key(),
        a.config.vega_settlement_vault,
        LiquidityError::InvalidDestination
    );
    let dest = load_token_account(&a.destination.to_account_info(), &token_program, &mint)?;
    require!(
        dest.owner != a.config.vega_vault_authority && dest.owner != a.pool_authority.key(),
        LiquidityError::InvalidDestination
    );
    let vault = load_token_account(&a.pool_vault.to_account_info(), &token_program, &mint)?;
    a.debt_pool.require_vault_covers_cash(vault.amount)?;

    a.debt_pool.record_withdraw(amount)?;
    let pool_key = a.debt_pool.key();
    let seeds: &[&[u8]] = &[
        POOL_AUTHORITY_SEED,
        pool_key.as_ref(),
        &[a.debt_pool.authority_bump],
    ];
    transfer_checked_exact(
        &a.token_program.to_account_info(),
        &a.pool_vault.to_account_info(),
        &a.settlement_mint.to_account_info(),
        &a.destination.to_account_info(),
        &a.pool_authority.to_account_info(),
        amount,
        SETTLEMENT_DECIMALS,
        &[seeds],
    )?;

    emit!(DebtPoolWithdrawn {
        pool: pool_key,
        destination: a.destination.key(),
        amount,
        cash_after: a.debt_pool.cash,
        total_debt_after: a.debt_pool.total_debt()?,
        ts: now,
    });
    Ok(())
}
