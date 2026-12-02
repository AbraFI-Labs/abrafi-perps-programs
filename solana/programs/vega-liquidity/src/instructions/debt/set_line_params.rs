use anchor_lang::prelude::*;

use crate::constants::{CONFIG_SEED, DEBT_POOL_SEED};
use crate::errors::LiquidityError;
use crate::events::LineParamsChanged;
use crate::math::{validate_line_params, validate_line_params_change};
use crate::state::{LineParams, LiquidityConfig};

#[derive(Accounts)]
pub struct SetLineParams<'info> {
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

/// Sets the credit-line parameters (values open; bounds in
/// `math::validate_line_params`, against the `min_borrow` in force).
///
/// `re_reserve_released` is one-way (`math::validate_line_params_change`):
/// turning it off would count capacity released while it was on against the
/// limit and could put a record over its authorized limit.
///
/// The pool, when it exists, is accrued first (interest and reservation fee)
/// at the old parameters and the current pause state, so a fee change never
/// applies to time already passed.
pub fn set_line_params_handler(ctx: Context<SetLineParams>, params: LineParams) -> Result<()> {
    let config = &mut ctx.accounts.config;
    validate_line_params(&params, config.debt_params.min_borrow)?;
    validate_line_params_change(&config.line_params, &params)?;
    let now = Clock::get()?.unix_timestamp;
    let old = config.line_params;

    let pool_info = ctx.accounts.debt_pool.to_account_info();
    if let Some((a, f)) = super::accrue_created_pool(&pool_info, config, config.key(), now)? {
        super::emit_line_accrual(pool_info.key(), &a, &f, now);
    }

    config.line_params = params;
    emit!(LineParamsChanged {
        old,
        new: params,
        ts: now
    });
    Ok(())
}
