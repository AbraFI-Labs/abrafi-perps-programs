use anchor_lang::prelude::*;

use super::emit_line_accrual;
use crate::caller::{require_vega_caller, require_vega_trader_account_kind};
use crate::constants::*;
use crate::errors::LiquidityError;
use crate::events::AuctionFeeReceived;
use crate::state::{DebtPool, LiquidityConfig};
use crate::token::{load_token_account, transfer_checked_exact};

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug)]
pub struct ReceiveAuctionFeeArgs {
    pub interface_version: u16,
    /// USDaf raw units, more than 0.
    pub amount: u64,
}

#[derive(Accounts)]
pub struct ReceiveAuctionFee<'info> {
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
    /// exactly this fee, as for a repayment.
    #[account(
        seeds = [PULL_AUTHORITY_SEED, debt_pool.key().as_ref()],
        bump = debt_pool.pull_authority_bump,
    )]
    pub repay_pull: UncheckedAccount<'info>,

    /// CHECK: the seller, a Vega `TraderAccount` (owner and discriminator
    /// checked by `caller::require_vega_trader_account_kind`); named in the
    /// event only.
    pub trader_account: UncheckedAccount<'info>,

    /// CHECK: Vega's pooled USDaf vault, the fee's source.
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

/// Takes a forced sale's auction fee from Vega's USDaf vault into the debt
/// pool, where it joins the lenders' cash. Vega only; Vega approves
/// `repay_pull` for the fee beforehand. Gated as a liquidation repayment is:
/// the debt path open and the liquidation switch on.
///
/// Checks, in order: interface version (10005); Vega's caller (10004);
/// trader account kind; the debt path open (10006 global, debt pause);
/// liquidation switch (`OnHold`); `amount` above 0; both token accounts of
/// the settlement mint; the allowance. Accrues the pool first, so interest
/// up to now is charged at the utilisation before the fee.
pub fn receive_auction_fee_handler(
    ctx: Context<ReceiveAuctionFee>,
    args: ReceiveAuctionFeeArgs,
) -> Result<()> {
    let a = ctx.accounts;
    require!(
        args.interface_version == a.config.interface_version,
        LiquidityError::InterfaceVersionMismatch
    );
    require_vega_caller(&a.config, &a.vega_caller.to_account_info())?;
    require_vega_trader_account_kind(&a.trader_account.to_account_info())?;
    a.config.require_debt_open()?;
    a.config.require_liquidation_use()?;
    require!(args.amount > 0, LiquidityError::ZeroAmount);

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
    a.debt_pool.record_auction_fee(args.amount)?;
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
    emit!(AuctionFeeReceived {
        pool: pool_key,
        trader_account: a.trader_account.key(),
        amount: args.amount,
        cash_after: a.debt_pool.cash,
        ts: now,
    });
    Ok(())
}
