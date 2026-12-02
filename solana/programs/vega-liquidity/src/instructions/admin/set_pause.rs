use anchor_lang::prelude::*;

use crate::constants::{CONFIG_SEED, DEBT_POOL_SEED};
use crate::errors::LiquidityError;
use crate::events::PauseChanged;
use crate::instructions::debt::{accrue_created_pool, emit_line_accrual};
use crate::state::{LiquidityConfig, PauseScope};

#[derive(Accounts)]
pub struct SetPause<'info> {
    #[account(
        mut,
        seeds = [CONFIG_SEED],
        bump = config.bump,
    )]
    pub config: Account<'info, LiquidityConfig>,

    /// The pause authority or the admin to pause; the admin only to unpause.
    pub authority: Signer<'info>,

    /// CHECK: the canonical debt pool of the configured USDaf mint (seeds
    /// checked here), accrued before the flag changes because no interest
    /// runs while the debt pool is paused. An empty system account until the
    /// pool is created; once it exists the handler loads it as a `DebtPool`
    /// (owner and discriminator checked).
    #[account(
        mut,
        seeds = [DEBT_POOL_SEED, config.settlement_mint.as_ref()],
        bump,
    )]
    pub debt_pool: UncheckedAccount<'info>,
}

/// PROPOSED: fail closed. The pause key has no timelock, so it can stop
/// things fast, but only the admin can restart them.
///
/// The debt pool is accrued first (interest and reservation fee) at the pause
/// state before the change: up to a pause at the running rates, and over a
/// paused period at 0, whose checkpoints then move to now, so the paused time
/// is skipped for every borrower and reservation
/// (`LiquidityConfig::interest_paused`).
pub fn set_pause_handler(ctx: Context<SetPause>, scope: PauseScope, paused: bool) -> Result<()> {
    let config = &mut ctx.accounts.config;
    let by = ctx.accounts.authority.key();
    let allowed = if paused {
        by == config.admin || by == config.pause_authority
    } else {
        by == config.admin
    };
    require!(allowed, LiquidityError::Unauthorized);
    let now = Clock::get()?.unix_timestamp;
    let pool_info = ctx.accounts.debt_pool.to_account_info();
    if let Some((a, f)) = accrue_created_pool(&pool_info, config, config.key(), now)? {
        emit_line_accrual(pool_info.key(), &a, &f, now);
    }
    let auctions_were_open = !config.global_paused && !config.auction_paused;
    match scope {
        PauseScope::Global => config.global_paused = paused,
        PauseScope::Debt => config.debt_paused = paused,
        PauseScope::Auction => config.auction_paused = paused,
    }
    // Purchases possible again after a pause that stopped them: a lot open
    // across it was not purchasable for its whole life.
    if !auctions_were_open && !config.global_paused && !config.auction_paused {
        config.auctions_resumed_ts = now;
    }
    emit!(PauseChanged {
        scope,
        paused,
        by,
        ts: now
    });
    Ok(())
}
