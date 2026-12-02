use anchor_lang::prelude::*;

use super::{emit_line_accrual, load_line_record, store_line_record};
use crate::caller::{require_vega_caller, require_vega_trader_account_kind};
use crate::constants::*;
use crate::errors::LiquidityError;
use crate::events::LineReleased;
use crate::preflight::release_quote;
use crate::state::{DebtPool, LiquidityConfig};

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug)]
pub struct ReleaseLineArgs {
    pub interface_version: u16,
    /// USDaf raw units of the reservation to give back to the pool.
    pub amount: u64,
}

#[derive(Accounts)]
pub struct ReleaseLine<'info> {
    #[account(
        seeds = [CONFIG_SEED],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, LiquidityConfig>>,

    /// CHECK: must sign and be Vega's caller PDA; checked by
    /// `caller::require_vega_caller`.
    pub vega_caller: UncheckedAccount<'info>,

    #[account(
        mut,
        seeds = [DEBT_POOL_SEED, config.settlement_mint.as_ref()],
        bump = debt_pool.bump,
        has_one = config @ LiquidityError::InvalidDebtPool,
    )]
    pub debt_pool: Box<Account<'info, DebtPool>>,

    /// CHECK: a Vega `TraderAccount` (owner and discriminator checked by
    /// `caller::require_vega_trader_account_kind`); the record's address is
    /// derived from it.
    pub trader_account: UncheckedAccount<'info>,

    /// CHECK: the trader's line record; owner, discriminator, canonical
    /// address and version checked by `load_line_record`.
    #[account(mut)]
    pub borrow_record: UncheckedAccount<'info>,
}

/// Gives `amount` of `trader_account`'s reservation back to the pool's free
/// cash. Vega only. No pause or flag of this program blocks it: a release
/// only frees pool cash and stops the reservation fee.
///
/// Checks, in order: interface version (10005); Vega's caller (10004);
/// trader account (10016); line record present (10053) at its canonical
/// address with its version (10015); then the quote: binding (10015),
/// `amount > 0` (10010), `amount <= reserved` (10048).
pub fn release_line_handler(ctx: Context<ReleaseLine>, args: ReleaseLineArgs) -> Result<()> {
    let a = ctx.accounts;
    // Version first: a caller built for another interface may lay out its
    // accounts differently, so nothing else it passed is read.
    require!(
        args.interface_version == a.config.interface_version,
        LiquidityError::InterfaceVersionMismatch
    );
    require_vega_caller(&a.config, &a.vega_caller.to_account_info())?;
    let trader_info = a.trader_account.to_account_info();
    require_vega_trader_account_kind(&trader_info)?;

    let pool_key = a.debt_pool.key();
    let trader = a.trader_account.key();
    let record_info = a.borrow_record.to_account_info();
    let mut record = load_line_record(&record_info, &pool_key, &trader)?;
    let now = Clock::get()?.unix_timestamp;
    let quote = release_quote(
        &a.config,
        &pool_key,
        &a.debt_pool,
        &trader,
        &record,
        args.interface_version,
        args.amount,
        now,
    )?;

    a.debt_pool
        .apply_line_accrual(&quote.accrual, &quote.fee_accrual)?;
    emit_line_accrual(pool_key, &quote.accrual, &quote.fee_accrual, now);
    let re_reserve = a.config.line_params.re_reserve_released;
    a.debt_pool
        .record_release(&mut record, args.amount, re_reserve)?;
    // Unreachable by construction (same ledger method on copies); a guard
    // against drift.
    require!(
        quote.record.reserved == record.reserved
            && quote.record.released_never_drawn == record.released_never_drawn
            && quote.pool.total_reserved == a.debt_pool.total_reserved,
        LiquidityError::AccountingInvariant
    );
    store_line_record(&record_info, &record)?;

    emit!(LineReleased {
        record: record_info.key(),
        trader_account: trader,
        amount: args.amount,
        reserved: record.reserved,
        released_never_drawn: record.released_never_drawn,
        total_reserved: a.debt_pool.total_reserved,
        ts: now,
    });
    Ok(())
}
