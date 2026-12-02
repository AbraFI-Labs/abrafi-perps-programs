use anchor_lang::prelude::*;
use anchor_lang::solana_program::program::set_return_data;

use super::emit_line_accrual;
use crate::caller::{require_vega_caller, require_vega_trader_account_kind};
use crate::constants::*;
use crate::errors::LiquidityError;
use crate::events::{BorrowRecordClosed, Repaid};
use crate::state::{BorrowRecord, DebtPool, LiquidityConfig};
use crate::token::{load_token_account, transfer_checked_exact};

/// Where the repaid USDaf comes from, as Vega states it. All of them are
/// paid out of Vega's USDaf vault; the source only selects the gate.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepaySource {
    /// The trader repays voluntarily from their USDaf. Allowed even while
    /// the program or the debt pool is paused, so a trader can always stop
    /// interest from growing.
    TraderUsdaf,
    /// Automatic repayment from a later settlement gain; behind
    /// `auto_repay_enabled`, off until the policy is decided.
    SettlementGain,
    /// Liquidation; refused while the liquidation hook
    /// (`liquidation_use_enabled`) is off.
    Liquidation,
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug)]
pub struct RepayArgs {
    pub interface_version: u16,
    /// Most USDaf raw units to pay; the payment is capped at the debt.
    pub max_amount: u64,
    pub source: RepaySource,
}

#[derive(Accounts)]
pub struct Repay<'info> {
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
    /// exactly this payment. It signs only repayments into this pool.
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

    /// CHECK: receives the record's rent if this payment clears it.
    #[account(
        mut,
        address = borrow_record.rent_payer @ LiquidityError::Unauthorized,
    )]
    pub rent_payer: UncheckedAccount<'info>,

    /// CHECK: Vega's pooled USDaf vault, the payment's source.
    #[account(
        mut,
        address = config.vega_settlement_vault @ LiquidityError::InvalidVegaVault,
    )]
    pub vega_settlement_vault: UncheckedAccount<'info>,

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

/// Repays up to `max_amount` of `trader_account`'s debt from Vega's USDaf
/// vault: reservation fee, then interest, then principal. `TraderUsdaf`
/// repayments run even while paused; the other sources need the debt path
/// open. Vega only; Vega approves `repay_pull` for the payment beforehand.
/// A line record is never closed. The close branch below needs a record
/// that was never authorized (consent version 0, limit 0, nothing used),
/// and every record is created by `set_line_authorization` with a consent
/// version of at least 1, so the branch is unreachable for line records; it
/// stays only as a guard until the owner decides on removing it with the
/// `rent_payer` account. Returns the amount paid (u64 LE) as return data.
pub fn repay_handler(ctx: Context<Repay>, args: RepayArgs) -> Result<()> {
    let a = ctx.accounts;
    require!(
        args.interface_version == a.config.interface_version,
        LiquidityError::InterfaceVersionMismatch
    );
    require_vega_caller(&a.config, &a.vega_caller.to_account_info())?;
    require_vega_trader_account_kind(&a.trader_account.to_account_info())?;
    match args.source {
        // The trader's own repayment is never paused (owner decision).
        RepaySource::TraderUsdaf => {}
        RepaySource::SettlementGain => {
            a.config.require_debt_open()?;
            a.config.require_auto_repay()?;
        }
        RepaySource::Liquidation => {
            a.config.require_debt_open()?;
            a.config.require_liquidation_use()?;
        }
    }
    require!(args.max_amount > 0, LiquidityError::ZeroAmount);
    require!(
        a.borrow_record.version == ACCOUNT_VERSION,
        LiquidityError::RecordMismatch
    );

    let (token_program, mint) = (a.config.settlement_token_program, a.config.settlement_mint);
    let source = load_token_account(
        &a.vega_settlement_vault.to_account_info(),
        &token_program,
        &mint,
    )?;
    load_token_account(&a.pool_vault.to_account_info(), &token_program, &mint)?;

    let now = Clock::get()?.unix_timestamp;
    let pool_key = a.debt_pool.key();
    let (accrual, fee_accrual) = a.debt_pool.accrue_line(now, &a.config)?;
    emit_line_accrual(pool_key, &accrual, &fee_accrual, now);

    let debt = a.debt_pool.record_owed(&a.borrow_record)?;
    let pay = args.max_amount.min(debt);
    require!(pay > 0, LiquidityError::NothingToRepay);
    source.require_delegate(&a.repay_pull.key(), pay)?;

    let outcome = a.debt_pool.record_repay(&mut a.borrow_record, pay)?;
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
        pay,
        SETTLEMENT_DECIMALS,
        &[seeds],
    )?;

    set_return_data(&pay.to_le_bytes());
    let trader = a.trader_account.key();
    emit!(Repaid {
        pool: pool_key,
        trader_account: trader,
        paid: outcome.paid,
        fee_part: outcome.fee_part,
        interest_part: outcome.interest_part,
        principal_part: outcome.principal_part,
        debt_after: outcome.debt_after,
        cash_after: a.debt_pool.cash,
        source: args.source,
        ts: now,
    });
    // Unreachable for line records (see the handler's doc); kept as a guard.
    if outcome.closed {
        let record_info = a.borrow_record.to_account_info();
        let lamports = record_info.lamports();
        a.borrow_record.close(a.rent_payer.to_account_info())?;
        emit!(BorrowRecordClosed {
            record: record_info.key(),
            trader_account: trader,
            rent_payer: a.rent_payer.key(),
            lamports,
            ts: now,
        });
    }
    Ok(())
}
