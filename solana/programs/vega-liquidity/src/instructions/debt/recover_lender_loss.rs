use anchor_lang::prelude::*;

use super::emit_line_accrual;
use crate::caller::{require_vega_caller, require_vega_trader_account_kind};
use crate::constants::*;
use crate::errors::LiquidityError;
use crate::events::LenderLossRecovered;
use crate::state::{BorrowRecord, DebtPool, LiquidityConfig};
use crate::token::{load_token_account, transfer_checked_exact};

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug)]
pub struct RecoverLenderLossArgs {
    pub interface_version: u16,
    /// USDaf raw units, more than 0 and at most the record's written-off loss.
    pub amount: u64,
}

#[derive(Accounts)]
pub struct RecoverLenderLoss<'info> {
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

    /// CHECK: the pool's own vault (address bound to the pool).
    #[account(
        mut,
        address = debt_pool.vault @ LiquidityError::InvalidDebtPool,
    )]
    pub pool_vault: UncheckedAccount<'info>,

    /// CHECK: data-less PDA Vega approves as delegate on its USDaf vault for
    /// exactly this amount, as for a repayment.
    #[account(
        seeds = [PULL_AUTHORITY_SEED, debt_pool.key().as_ref()],
        bump = debt_pool.pull_authority_bump,
    )]
    pub repay_pull: UncheckedAccount<'info>,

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

    /// CHECK: Vega's pooled USDaf vault, the source.
    #[account(
        mut,
        address = config.vega_settlement_vault @ LiquidityError::InvalidVegaVault,
    )]
    pub vega_settlement_vault: UncheckedAccount<'info>,

    /// CHECK: the configured settlement mint.
    #[account(
        address = config.settlement_mint @ LiquidityError::InvalidMint,
    )]
    pub settlement_mint: UncheckedAccount<'info>,

    /// CHECK: the configured token program of the settlement mint.
    #[account(
        address = config.settlement_token_program @ LiquidityError::InvalidTokenProgram,
        executable,
    )]
    pub token_program: UncheckedAccount<'info>,
}

/// Takes `amount` from Vega's USDaf vault into the debt pool as a payment
/// of a loss the pool wrote off for this line (`record_lender_loss`): the
/// sale of collateral Vega's liquidation had recovered for the trader paid
/// it. The amount joins the lenders' cash and leaves the pool's and the
/// record's written-off loss. Vega only; Vega approves `repay_pull` for the
/// amount beforehand.
///
/// Gated as `record_lender_loss` is, by the program-wide pause only: the
/// debt pause and the liquidation switch do not stop it, since it only
/// makes the pool's books whole again, and a purchase that pays it could
/// not run under the program-wide pause anyway (`fill_lot`).
///
/// Checks, in order: interface version (10005); Vega's caller (10004);
/// trader account kind; global pause (10006); record version; `amount`
/// above 0 and at most what the record wrote off (`LenderLossNotRecorded`);
/// both token accounts of the settlement mint; the allowance. Accrues the
/// pool first, so interest up to now is charged at the utilisation before.
pub fn recover_lender_loss_handler(
    ctx: Context<RecoverLenderLoss>,
    args: RecoverLenderLossArgs,
) -> Result<()> {
    let a = ctx.accounts;
    require!(
        args.interface_version == a.config.interface_version,
        LiquidityError::InterfaceVersionMismatch
    );
    require_vega_caller(&a.config, &a.vega_caller.to_account_info())?;
    require_vega_trader_account_kind(&a.trader_account.to_account_info())?;
    a.config.require_not_globally_paused()?;
    require!(
        a.borrow_record.version == ACCOUNT_VERSION,
        LiquidityError::RecordMismatch
    );
    require!(args.amount > 0, LiquidityError::ZeroAmount);
    require!(
        args.amount <= a.borrow_record.lender_loss_recorded,
        LiquidityError::LenderLossNotRecorded
    );

    let (token_program, mint) = (a.config.settlement_token_program, a.config.settlement_mint);
    let source = load_token_account(
        &a.vega_settlement_vault.to_account_info(),
        &token_program,
        &mint,
    )?;
    load_token_account(&a.pool_vault.to_account_info(), &token_program, &mint)?;
    source.require_delegate(&a.repay_pull.key(), args.amount)?;

    let now = Clock::get()?.unix_timestamp;
    let pool_key = a.debt_pool.key();
    let (accrual, fee_accrual) = a.debt_pool.accrue_line(now, &a.config)?;
    emit_line_accrual(pool_key, &accrual, &fee_accrual, now);
    a.debt_pool
        .record_loss_recovery(&mut a.borrow_record, args.amount)?;
    let seeds: &[&[u8]] = &[
        PULL_AUTHORITY_SEED,
        pool_key.as_ref(),
        &[a.debt_pool.pull_authority_bump],
    ];
    transfer_checked_exact(
        &a.token_program.to_account_info(),
        &a.vega_settlement_vault.to_account_info(),
        &a.settlement_mint.to_account_info(),
        &a.pool_vault.to_account_info(),
        &a.repay_pull.to_account_info(),
        args.amount,
        SETTLEMENT_DECIMALS,
        &[seeds],
    )?;
    emit!(LenderLossRecovered {
        pool: pool_key,
        trader_account: a.trader_account.key(),
        amount: args.amount,
        lender_loss_left: a.borrow_record.lender_loss_recorded,
        total_lender_loss: a.debt_pool.total_lender_loss,
        cash_after: a.debt_pool.cash,
        ts: now,
    });
    Ok(())
}
