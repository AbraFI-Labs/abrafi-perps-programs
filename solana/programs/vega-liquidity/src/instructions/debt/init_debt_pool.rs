use anchor_lang::prelude::*;

use crate::constants::*;
use crate::errors::LiquidityError;
use crate::events::DebtPoolInitialized;
use crate::state::{DebtPool, LiquidityConfig};
use crate::token::{initialize_account3, load_token_account, TOKEN_ACCOUNT_LEN};

#[derive(Accounts)]
pub struct InitDebtPool<'info> {
    #[account(
        seeds = [CONFIG_SEED],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, LiquidityConfig>>,

    #[account(address = config.admin @ LiquidityError::Unauthorized)]
    pub admin: Signer<'info>,

    #[account(mut)]
    pub payer: Signer<'info>,

    #[account(
        init,
        payer = payer,
        space = DebtPool::LEN,
        seeds = [DEBT_POOL_SEED, config.settlement_mint.as_ref()],
        bump,
    )]
    pub debt_pool: Box<Account<'info, DebtPool>>,

    /// CHECK: data-less PDA that owns the pool vault and signs lending and
    /// treasury withdrawals.
    #[account(
        seeds = [POOL_AUTHORITY_SEED, debt_pool.key().as_ref()],
        bump,
    )]
    pub pool_authority: UncheckedAccount<'info>,

    /// CHECK: allocated here at the base token-account size, owned by the
    /// token program, and initialised in the handler. The USDaf mint carries
    /// no extension (checked at `initialize`), so the base size is enough.
    #[account(
        init,
        payer = payer,
        space = TOKEN_ACCOUNT_LEN,
        owner = token_program.key(),
        seeds = [POOL_VAULT_SEED, debt_pool.key().as_ref()],
        bump,
    )]
    pub pool_vault: UncheckedAccount<'info>,

    /// CHECK: the configured settlement mint.
    #[account(address = config.settlement_mint @ LiquidityError::InvalidMint)]
    pub settlement_mint: UncheckedAccount<'info>,

    /// CHECK: the configured token program of the settlement mint.
    #[account(
        address = config.settlement_token_program @ LiquidityError::InvalidTokenProgram,
        executable,
    )]
    pub token_program: UncheckedAccount<'info>,

    pub system_program: Program<'info, System>,
}

/// Creates the debt pool for the configured USDaf mint and its vault. Admin
/// only; no pause gate because no money moves.
pub fn init_debt_pool_handler(ctx: Context<InitDebtPool>) -> Result<()> {
    let a = ctx.accounts;
    let pool_key = a.debt_pool.key();
    let pool_authority = a.pool_authority.key();
    initialize_account3(
        &a.token_program.to_account_info(),
        &a.pool_vault.to_account_info(),
        &a.settlement_mint.to_account_info(),
        &pool_authority,
    )?;
    // Read back what the token program wrote.
    let vault = load_token_account(
        &a.pool_vault.to_account_info(),
        &a.config.settlement_token_program,
        &a.config.settlement_mint,
    )?;
    require!(
        vault.owner == pool_authority && vault.amount == 0,
        LiquidityError::InvalidTokenAccount
    );

    let (pull_authority, pull_authority_bump) =
        Pubkey::find_program_address(&[PULL_AUTHORITY_SEED, pool_key.as_ref()], &crate::ID);
    let now = Clock::get()?.unix_timestamp;
    a.debt_pool.set_inner(DebtPool {
        version: ACCOUNT_VERSION,
        bump: ctx.bumps.debt_pool,
        authority_bump: ctx.bumps.pool_authority,
        config: a.config.key(),
        mint: a.config.settlement_mint,
        vault: a.pool_vault.key(),
        cash: 0,
        total_principal: 0,
        total_accrued_interest: 0,
        rate_accumulator: 0,
        last_accrual_ts: now,
        total_borrowed: 0,
        total_repaid_principal: 0,
        total_interest_repaid: 0,
        total_funded: 0,
        total_withdrawn: 0,
        total_interest_accrued: 0,
        pull_authority_bump,
        total_reserved: 0,
        total_consumed: 0,
        fee_accumulator: 0,
        fee_last_ts: now,
        total_fee_accrued: 0,
        total_fee_repaid: 0,
        total_lender_loss: 0,
        total_auction_fees: 0,
        total_lender_loss_recovered: 0,
        reserved: [0; 47],
    });
    emit!(DebtPoolInitialized {
        pool: pool_key,
        mint: a.config.settlement_mint,
        vault: a.pool_vault.key(),
        pool_authority,
        pull_authority,
        ts: now,
    });
    Ok(())
}
