use anchor_lang::prelude::*;

use super::{emit_line_accrual, load_line_record, store_line_record};
use crate::caller::{require_vega_caller, require_vega_trader_account};
use crate::constants::*;
use crate::errors::LiquidityError;
use crate::events::Borrowed;
use crate::math;
use crate::preflight::draw_quote;
use crate::state::{DebtPool, LiquidityConfig};
use crate::token::{load_token_account, read_token_account, transfer_checked_exact};

/// Why Vega draws on a line. Only losses may draw: the pool is not a general
/// lending facility.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawReason {
    /// A pending settlement loss.
    SettlementLoss,
    /// A loss realised by liquidation. Refused while the liquidation hook
    /// (`liquidation_use_enabled`) is off.
    LiquidationLoss,
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug)]
pub struct DrawLineArgs {
    pub interface_version: u16,
    /// USDaf raw units to draw from the record's reservation. Partial draws
    /// are allowed; Vega asks for the exact amount it needs.
    pub amount: u64,
    pub reason: DrawReason,
    /// The consent version Vega checked; must be the record's.
    pub consent_seq: u64,
}

#[derive(Accounts)]
pub struct DrawLine<'info> {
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

    /// CHECK: data-less PDA that owns the pool vault and signs the transfer.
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

    /// CHECK: a Vega `TraderAccount` (owner, discriminator and size checked
    /// by `caller::require_vega_trader_account`).
    pub trader_account: UncheckedAccount<'info>,

    /// CHECK: the trader's line record, which must exist; owner,
    /// discriminator, canonical address and version checked by
    /// `load_line_record`.
    #[account(mut)]
    pub borrow_record: UncheckedAccount<'info>,

    /// CHECK: Vega's pooled USDaf vault, the only place a draw may go.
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

/// Draws `amount` of `trader_account`'s reservation into Vega's USDaf vault
/// as principal, to cover a loss. Vega only. Every business check is
/// `preflight::draw_quote`, which Vega runs first; the handler adds the
/// caller and account checks and moves the money.
///
/// Checks, in order: interface version (10005); Vega's caller (10004);
/// trader account (10016); pool vault and Vega vault are token accounts of
/// the USDaf mint (10029) and distinct (10034); line record present (10053)
/// at its canonical address with its version (10015); then the quote: pool
/// vault not frozen (10029) and covering cash (10041), binding (10015),
/// `consent_seq` (10050), global and debt pause, borrow flag, configured
/// rate (10006, 10007, 10017), the liquidation hook for a `LiquidationLoss`
/// draw (10009), `amount > 0` (10010), `amount >= min_borrow` unless it is
/// the whole reservation (10011), `amount <= reserved` (10048),
/// `amount <= cash` (10012).
///
/// 10012 and 10034 are guards that cannot fire while the invariants hold
/// (reservations never exceed cash; the config's vault addresses differ),
/// kept so a broken invariant refuses instead of paying out.
pub fn draw_line_handler(ctx: Context<DrawLine>, args: DrawLineArgs) -> Result<()> {
    let a = ctx.accounts;
    // Version first: a caller built for another interface may lay out its
    // accounts differently, so nothing else it passed is read.
    require!(
        args.interface_version == a.config.interface_version,
        LiquidityError::InterfaceVersionMismatch
    );
    require_vega_caller(&a.config, &a.vega_caller.to_account_info())?;
    require_vega_trader_account(&a.trader_account.to_account_info())?;

    let (token_program, mint) = (a.config.settlement_token_program, a.config.settlement_mint);
    let vault = read_token_account(&a.pool_vault.to_account_info(), &token_program, &mint)?;
    load_token_account(
        &a.vega_settlement_vault.to_account_info(),
        &token_program,
        &mint,
    )?;
    require_keys_neq!(
        a.pool_vault.key(),
        a.vega_settlement_vault.key(),
        LiquidityError::DuplicateAccount
    );

    let pool_key = a.debt_pool.key();
    let trader = a.trader_account.key();
    let record_info = a.borrow_record.to_account_info();
    let mut record = load_line_record(&record_info, &pool_key, &trader)?;
    let now = Clock::get()?.unix_timestamp;
    let quote = draw_quote(
        &a.config,
        &pool_key,
        &a.debt_pool,
        &trader,
        &record,
        args.interface_version,
        args.amount,
        args.consent_seq,
        args.reason,
        &vault,
        now,
    )?;

    a.debt_pool
        .apply_line_accrual(&quote.accrual, &quote.fee_accrual)?;
    emit_line_accrual(pool_key, &quote.accrual, &quote.fee_accrual, now);
    a.debt_pool.record_draw(&mut record, args.amount)?;
    let owed = a.debt_pool.record_owed(&record)?;
    // Unreachable by construction (same ledger method on copies); a guard
    // against drift.
    require!(
        owed == quote.record.owed
            && record.principal_outstanding == quote.record.principal_outstanding
            && a.debt_pool.cash == quote.pool.cash,
        LiquidityError::AccountingInvariant
    );
    store_line_record(&record_info, &record)?;

    let seeds: &[&[u8]] = &[
        POOL_AUTHORITY_SEED,
        pool_key.as_ref(),
        &[a.debt_pool.authority_bump],
    ];
    transfer_checked_exact(
        &a.token_program.to_account_info(),
        &a.pool_vault.to_account_info(),
        &a.settlement_mint.to_account_info(),
        &a.vega_settlement_vault.to_account_info(),
        &a.pool_authority.to_account_info(),
        args.amount,
        SETTLEMENT_DECIMALS,
        &[seeds],
    )?;

    let util = math::utilisation_wad(a.debt_pool.cash, a.debt_pool.total_principal)?;
    emit!(Borrowed {
        pool: pool_key,
        trader_account: trader,
        amount: args.amount,
        principal_after: record.principal_outstanding,
        debt_after: owed,
        reserved: record.reserved,
        consumed: record.consumed,
        cash_after: a.debt_pool.cash,
        utilisation_bps: math::utilisation_bps(util)?,
        rate_bps: math::borrow_rate_bps(util, &a.config.debt_params)?,
        reason: args.reason,
        ts: now,
    });
    Ok(())
}
