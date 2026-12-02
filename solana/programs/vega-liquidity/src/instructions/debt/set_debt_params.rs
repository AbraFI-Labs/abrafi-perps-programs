use anchor_lang::prelude::*;

use crate::constants::{CONFIG_SEED, DEBT_POOL_SEED};
use crate::errors::LiquidityError;
use crate::events::DebtParamsChanged;
use crate::math::{validate_debt_params, validate_line_params};
use crate::state::{DebtParams, LiquidityConfig};

#[derive(Accounts)]
pub struct SetDebtParams<'info> {
    #[account(
        mut,
        seeds = [CONFIG_SEED],
        bump = config.bump,
    )]
    pub config: Account<'info, LiquidityConfig>,

    #[account(address = config.admin @ LiquidityError::Unauthorized)]
    pub admin: Signer<'info>,

    /// CHECK: the canonical debt pool of the configured USDaf mint (seeds
    /// checked here). Until the pool is created it is an empty system
    /// account; once it exists the handler loads it as a `DebtPool` (owner and
    /// discriminator checked) and accrues it at the old parameters.
    #[account(
        mut,
        seeds = [DEBT_POOL_SEED, config.settlement_mint.as_ref()],
        bump,
    )]
    pub debt_pool: UncheckedAccount<'info>,
}

/// Sets the rate curve and borrow limits (values open; bounds in
/// `math::validate_debt_params`).
///
/// The pool, when it exists, is accrued at the old parameters (and the
/// current pause state) first, so a rate change never applies to time
/// already passed.
pub fn set_debt_params_handler(ctx: Context<SetDebtParams>, params: DebtParams) -> Result<()> {
    validate_debt_params(&params)?;
    let now = Clock::get()?.unix_timestamp;
    let config = &mut ctx.accounts.config;
    // A new `min_borrow` may not rise above the per-record line cap in force.
    validate_line_params(&config.line_params, params.min_borrow)?;
    let old = config.debt_params;

    let pool_info = ctx.accounts.debt_pool.to_account_info();
    if let Some((a, f)) = super::accrue_created_pool(&pool_info, config, config.key(), now)? {
        super::emit_line_accrual(pool_info.key(), &a, &f, now);
    }

    config.debt_params = params;
    emit!(DebtParamsChanged {
        old,
        new: params,
        ts: now
    });
    Ok(())
}
