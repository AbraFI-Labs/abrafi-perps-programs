use anchor_lang::prelude::*;
use anchor_lang::solana_program::program::set_return_data;

use super::emit_line_accrual;
use crate::caller::{require_vega_caller, require_vega_trader_account_kind};
use crate::constants::*;
use crate::errors::LiquidityError;
use crate::events::LenderLossRecorded;
use crate::state::{BorrowRecord, DebtPool, LiquidityConfig};

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug)]
pub struct RecordLenderLossArgs {
    pub interface_version: u16,
    /// Most principal to write off, USDaf raw units.
    pub max_principal: u64,
    /// Most reservation fee and interest to write off (fee first), USDaf raw
    /// units.
    pub max_interest_fee: u64,
}

#[derive(Accounts)]
pub struct RecordLenderLoss<'info> {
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
    /// `caller::require_vega_trader_account_kind`; the record's seeds bind it).
    pub trader_account: UncheckedAccount<'info>,

    #[account(
        mut,
        seeds = [BORROW_RECORD_SEED, debt_pool.key().as_ref(), trader_account.key().as_ref()],
        bump = borrow_record.bump,
        constraint = borrow_record.pool == debt_pool.key()
            && borrow_record.trader_account == trader_account.key() @ LiquidityError::RecordMismatch,
    )]
    pub borrow_record: Box<Account<'info, BorrowRecord>>,
}

/// Writes off what a trader's line still owes once Vega's liquidation has
/// sold all of the trader's collateral (Vega checks that): up to
/// `max_interest_fee` of reservation fee then interest and up to
/// `max_principal` of principal, and releases the line's reservation.
/// Moves no tokens. Vega only. Not stopped by the debt pause (recording a
/// loss that already happened only makes the pool's books true); stopped by
/// the program-wide pause and while the liquidation switch is off.
///
/// Checks, in order: interface version (10005); Vega's caller (10004);
/// trader account kind; global pause (10006); liquidation switch (`OnHold`);
/// record version; something to write off (`NothingToRepay`). Returns the
/// amount written off (u64 LE) as return data.
pub fn record_lender_loss_handler(
    ctx: Context<RecordLenderLoss>,
    args: RecordLenderLossArgs,
) -> Result<()> {
    let a = ctx.accounts;
    require!(
        args.interface_version == a.config.interface_version,
        LiquidityError::InterfaceVersionMismatch
    );
    require_vega_caller(&a.config, &a.vega_caller.to_account_info())?;
    require_vega_trader_account_kind(&a.trader_account.to_account_info())?;
    a.config.require_not_globally_paused()?;
    a.config.require_liquidation_use()?;
    require!(
        a.borrow_record.version == ACCOUNT_VERSION,
        LiquidityError::RecordMismatch
    );
    let now = Clock::get()?.unix_timestamp;
    let pool_key = a.debt_pool.key();
    let (accrual, fee_accrual) = a.debt_pool.accrue_line(now, &a.config)?;
    emit_line_accrual(pool_key, &accrual, &fee_accrual, now);
    let re_reserve = a.config.line_params.re_reserve_released;
    let w = a.debt_pool.record_write_off(
        &mut a.borrow_record,
        args.max_principal,
        args.max_interest_fee,
        re_reserve,
    )?;
    let written = w
        .principal
        .checked_add(w.interest)
        .and_then(|v| v.checked_add(w.fee))
        .ok_or_else(|| error!(LiquidityError::MathOverflow))?;
    set_return_data(&written.to_le_bytes());
    emit!(LenderLossRecorded {
        pool: pool_key,
        trader_account: a.trader_account.key(),
        principal: w.principal,
        interest: w.interest,
        fee: w.fee,
        released: w.released,
        debt_after: w.debt_after,
        total_lender_loss: a.debt_pool.total_lender_loss,
        ts: now,
    });
    Ok(())
}
