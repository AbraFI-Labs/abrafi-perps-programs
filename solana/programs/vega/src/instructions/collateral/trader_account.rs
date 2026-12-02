//! Onboarding (`create_trader_account`): creates a wallet's trader account at
//! `account_index` together with its accounts in the root's USDaf cash pool:
//! the empty `FundingCash`, CROSS `FundingPortfolio`, `FundingSettlement` and
//! empty `FundingCollateral`. The owner signs and pays once; settlement later
//! writes the cash, portfolio and settlement account without any trader
//! signature.
//!
//! The pool accounts are created with the trader account because the deposit
//! credits the cash, the fill loads the cash, the portfolio and the settlement
//! account (pending gains and the uncovered-loss mirror) of the same trader,
//! and every pooled trader has a collateral list (empty until a non-USDaf
//! deposit).
use crate::constants::{TRADER_SEED, VEGA_STATE_SEED};
use crate::instructions::admin::clearing_funding_state::{
    supported_root, FundingAdmissionError, CASH_POOL_SEED, FUNDING_CASH_SEED,
};
use crate::state::config::{ProtocolConfig, PROTOCOL_CONFIG_SEED};
use crate::state::funding::{CashPool, FundingCash, FundingPortfolio};
use crate::state::{
    FundingCollateral, FundingSettlement, PendingGainSlot, FUNDING_COLLATERAL_SEED,
    FUNDING_COLLATERAL_VERSION, FUNDING_SETTLEMENT_SEED, FUNDING_SETTLEMENT_VERSION,
    MAX_PENDING_GAIN_SLOTS,
};
use crate::*;

pub use crate::constants::FUNDING_PORTFOLIO_SEED;

/// Anchor creates the accounts before any handler code runs, so every check is
/// made here before the first field write; a refusal rolls all five creations
/// back with the transaction.
pub fn handler_create_trader_account(
    ctx: Context<CreateTraderAccount>,
    account_index: u16,
    epoch: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    supported_root(&a.vega_state)?;
    // The index must be below the current cap, which may have been lowered
    // since accounts at higher indices were created. No instruction closes a
    // trader account; a close path added later must keep this check, so an
    // index at or above the cap is never created again.
    let cap = a.config.trader_account_cap;
    require!(
        account_index < cap,
        crate::errors::SettlementError::TraderAccountIndexAboveCap
    );
    // A restricted wallet must not open a fresh account.
    crate::state::restriction::require_unrestricted(&a.restriction, &a.owner.key())?;
    let root = a.vega_state.key();
    require!(
        a.pool.version == crate::state::funding::CASH_POOL_VERSION
            && a.pool.units == 1
            && a.pool.epoch == epoch
            && a.pool.vega_state == root
            && a.pool.quote_mint == a.vega_state.settlement_mint,
        FundingAdmissionError::Binding
    );

    let trader_key = a.trader_account.key();
    let trader = &mut a.trader_account;
    trader.owner = a.owner.key();
    trader.account_index = account_index;
    trader.vega_state = root;
    trader.bump = ctx.bumps.trader_account;
    // Not a follower until a copy mandate binds it.
    trader.copy_mandate = Pubkey::default();

    let pool = a.pool.key();
    let c = &mut a.cash;
    c.version = crate::state::funding::FUNDING_CASH_VERSION;
    c.units = 1;
    c.epoch = epoch;
    c.pool = pool;
    c.trader_account = trader_key;
    c.usd_cash = 0;
    c.shares = 0;
    c.carry = 0;
    c.bump = ctx.bumps.cash;
    // No carried insurance budget (0 would mean "carried, and spent").
    c.carried_budget = crate::math::liquidation::CARRIED_BUDGET_NONE;

    // The account is zero-filled at creation; set only the non-zero fields an
    // empty CROSS portfolio must carry for `validate_funded` to accept it.
    let p = &mut a.portfolio;
    p.version = 2;
    p.units = 1;
    p.epoch = epoch;
    p.state.version = 1;
    p.state.pool = pool;
    p.state.trader_account = trader_key;
    p.state.bump = ctx.bumps.portfolio;
    p.state.history_version = crate::clearing_lifecycle::HISTORY_VERSION;
    p.state.margin_version = 1;
    p.state.isolated_version = 1;

    a.settlement.set_inner(FundingSettlement {
        version: FUNDING_SETTLEMENT_VERSION,
        units: 1,
        epoch,
        pool,
        trader_account: trader_key,
        recorded_loss: 0,
        slot_count: 0,
        slots: [PendingGainSlot::default(); MAX_PENDING_GAIN_SLOTS],
        overflow: 0,
        overflow_fee: 0,
        bump: ctx.bumps.settlement,
    });

    a.funding_collateral.set_inner(FundingCollateral {
        version: FUNDING_COLLATERAL_VERSION,
        epoch,
        pool,
        trader_account: trader_key,
        bump: ctx.bumps.funding_collateral,
        has_debt: false,
        balances: Vec::new(),
    });

    emit!(crate::events::TraderAccountCreated {
        trader_account: trader_key,
        owner: a.owner.key(),
        account_index,
        cap,
        pool,
        cash: a.cash.key(),
        portfolio: a.portfolio.key(),
        settlement: a.settlement.key(),
        epoch,
    });
    Ok(())
}

// Every account is boxed: the six created or read program accounts would not
// fit the 4 KiB SBF stack frame of the generated account validation unboxed.
#[derive(Accounts)]
#[instruction(account_index: u16, epoch: u64)]
pub struct CreateTraderAccount<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    /// Read for the trader-account cap. Only a root created with its config
    /// can open trader accounts.
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    /// CHECK: the owner's Vega compliance record address, derived and
    /// read by `require_unrestricted`; an address with no account is
    /// unrestricted.
    pub restriction: UncheckedAccount<'info>,
    #[account(
        init,
        payer = owner,
        space = TraderAccount::LEN,
        seeds = [TRADER_SEED, owner.key().as_ref(), &account_index.to_le_bytes()],
        bump,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    #[account(mut)]
    pub owner: Signer<'info>,
    /// The root's USDaf cash pool at `epoch`, at its stored (canonical, set by
    /// `initialize_cash_pool`) bump, which saves the bump search; its other
    /// stored fields are bound in the handler.
    #[account(
        seeds = [
            CASH_POOL_SEED,
            vega_state.key().as_ref(),
            vega_state.settlement_mint.as_ref(),
            &epoch.to_le_bytes(),
        ],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        init,
        payer = owner,
        space = FundingCash::LEN,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    #[account(
        init,
        payer = owner,
        space = FundingPortfolio::LEN,
        seeds = [FUNDING_PORTFOLIO_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump,
    )]
    pub portfolio: Box<Account<'info, FundingPortfolio>>,
    #[account(
        init,
        payer = owner,
        space = FundingSettlement::LEN,
        seeds = [FUNDING_SETTLEMENT_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump,
    )]
    pub settlement: Box<Account<'info, FundingSettlement>>,
    /// The trader's non-USDaf collateral list, created empty; deposits grow it.
    #[account(
        init,
        payer = owner,
        space = FundingCollateral::EMPTY_LEN,
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump,
    )]
    pub funding_collateral: Box<Account<'info, FundingCollateral>>,
    pub system_program: Program<'info, System>,
}

#[cfg(test)]
mod tests;
