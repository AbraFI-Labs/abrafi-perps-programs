use anchor_lang::prelude::*;

use super::{emit_line_accrual, load_line_record, store_line_record};
use crate::caller::{require_vega_caller, require_vega_trader_account};
use crate::constants::*;
use crate::errors::LiquidityError;
use crate::events::LineReserved;
use crate::preflight::reserve_quote;
use crate::state::{DebtPool, LiquidityConfig};

/// Why Vega reserves. Recorded in the event only; both follow the same rules.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReserveReason {
    /// Before a trade is accepted, so the fill can count the line.
    PreTrade,
    /// At settlement, when the existing line leaves part of a loss uncovered.
    SettlementReassessment,
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug)]
pub struct ReserveLineArgs {
    pub interface_version: u16,
    /// USDaf raw units to add to the reservation.
    pub amount: u64,
    /// The consent version Vega checked; must be the record's.
    pub consent_seq: u64,
    pub reason: ReserveReason,
}

#[derive(Accounts)]
pub struct ReserveLine<'info> {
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

    /// CHECK: a Vega `TraderAccount` (owner, discriminator and exact size
    /// checked by `caller::require_vega_trader_account`, as for a draw); the
    /// record's address is derived from it.
    pub trader_account: UncheckedAccount<'info>,

    /// CHECK: the trader's line record; owner, discriminator, canonical
    /// address and version checked by `load_line_record`.
    #[account(mut)]
    pub borrow_record: UncheckedAccount<'info>,
}

/// Sets `amount` of the pool's unreserved cash aside for `trader_account`'s
/// line. Vega only. Every business check is `preflight::reserve_quote`,
/// which Vega runs first; the handler adds the caller and account checks.
///
/// Checks, in order: interface version (10005); Vega's caller (10004);
/// trader account (10016); line record present (10053) at its canonical
/// address with its version (10015); then the quote: binding (10015),
/// `consent_seq` (10050), global and debt pause, borrow flag, configured
/// rate and the reserve flag (10006, 10007, 10017, 10049), `amount > 0`
/// (10010), the authorized limit (10045), the
/// per-record cap (10013), the pool's unreserved cash (10047).
pub fn reserve_line_handler(ctx: Context<ReserveLine>, args: ReserveLineArgs) -> Result<()> {
    let a = ctx.accounts;
    // Version first: a caller built for another interface may lay out its
    // accounts differently, so nothing else it passed is read.
    require!(
        args.interface_version == a.config.interface_version,
        LiquidityError::InterfaceVersionMismatch
    );
    require_vega_caller(&a.config, &a.vega_caller.to_account_info())?;
    let trader_info = a.trader_account.to_account_info();
    require_vega_trader_account(&trader_info)?;

    let pool_key = a.debt_pool.key();
    let trader = a.trader_account.key();
    let record_info = a.borrow_record.to_account_info();
    let mut record = load_line_record(&record_info, &pool_key, &trader)?;
    let now = Clock::get()?.unix_timestamp;
    let quote = reserve_quote(
        &a.config,
        &pool_key,
        &a.debt_pool,
        &trader,
        &record,
        args.interface_version,
        args.amount,
        args.consent_seq,
        now,
    )?;

    a.debt_pool
        .apply_line_accrual(&quote.accrual, &quote.fee_accrual)?;
    emit_line_accrual(pool_key, &quote.accrual, &quote.fee_accrual, now);
    let line = a.config.line_params;
    a.debt_pool
        .record_reserve(&mut record, args.amount, &line)?;
    // Unreachable by construction: the quote ran the same ledger method on
    // copies of the same state. Kept as a guard against drift.
    require!(
        quote.record.reserved == record.reserved
            && quote.pool.total_reserved == a.debt_pool.total_reserved,
        LiquidityError::AccountingInvariant
    );
    store_line_record(&record_info, &record)?;

    emit!(LineReserved {
        record: record_info.key(),
        trader_account: trader,
        amount: args.amount,
        reserved: record.reserved,
        consumed: record.consumed,
        authorized_limit: record.authorized_limit,
        total_reserved: a.debt_pool.total_reserved,
        cash: a.debt_pool.cash,
        reason: args.reason,
        ts: now,
    });
    Ok(())
}
