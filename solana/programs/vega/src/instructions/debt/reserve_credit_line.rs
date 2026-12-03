//! `reserve_credit_line`: before the sequencer accepts an order that adds
//! risk, the settler raises the trader's funded reservation R to the account
//! total its sizing model needs. The reservation is real pool USDaf set aside
//! in vega-liquidity for this trader; it is not lent and no other account can
//! be promised it. If it cannot be made, the trade is not accepted.
//!
//! Settler only (`ProtocolConfig.settler`, refused while unset). Refused
//! under the global and the soft pause, since a reservation backs new risk.
//! The owner's standing
//! consent must exist and not have expired; its `seq` binds the reservation to
//! the consent Vega checked. vega-liquidity then checks the authorization
//! room, its per-record cap, its unreserved cash and its own pauses and
//! flags, and any refusal fails this instruction with its own code.
//!
//! The line belongs to one cash pool: the first reservation (or draw)
//! binds it to this pool. A line bound to another pool is refused
//! (`LinePoolMismatch`) while it owes or holds anything there; an empty
//! line moves to this pool.
//!
//! A reservation sets the trader's debt marker (`FundingCollateral::has_debt`):
//! the reservation fee runs on R, so every later margin check must read the
//! line record, and a USDaf deposit must take the debt accounts to pay it.
use crate::constants::{TRADER_SEED, VEGA_STATE_SEED};
use crate::{
    errors::{CreditLineError, SettlementError, VegaError},
    events::{CreditLineChangeReason, CreditLineChanged},
    instructions::admin::clearing_funding_state::CASH_POOL_SEED,
    instructions::debt::credit_line::{bind_line_root, reserve_amount, LineCpi},
    instructions::debt::debt_margin,
    state::{
        funding::CashPool, FundingCollateral, ProtocolConfig, TraderAccount, VegaState,
        BORROW_CONSENT_SEED, FUNDING_COLLATERAL_SEED, PROTOCOL_CONFIG_SEED,
    },
};
use anchor_lang::prelude::*;
use vega_liquidity::constants::VEGA_LIQUIDITY_CALLER_SEED;
use vega_liquidity::instructions::ReserveReason;

#[derive(Accounts)]
pub struct ReserveCreditLine<'info> {
    /// The protocol root (pauses, USDaf mint).
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    /// The root's protocol config: only its settler may reserve.
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
        constraint = config.settler != Pubkey::default()
            && settler.key() == config.settler
            @ SettlementError::UnauthorizedSubmitter,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    /// The root's USDaf cash pool of `epoch`. Read only.
    #[account(
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &pool.epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    /// The trader whose line is reserved.
    #[account(
        seeds = [TRADER_SEED, trader_account.owner.as_ref(), &trader_account.account_index.to_le_bytes()],
        bump = trader_account.bump,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    /// CHECK: the owner's standing consent at its canonical address (an empty
    /// system account when there is none); read by `debt_margin::load_consent`.
    /// Writable: the first reservation binds the line to this cash pool.
    #[account(
        mut,
        seeds = [BORROW_CONSENT_SEED, vega_state.key().as_ref(), trader_account.key().as_ref()],
        bump,
    )]
    pub borrow_consent: UncheckedAccount<'info>,
    /// The trader's collateral list in this pool: binds the pool to the
    /// trader, and holds the debt marker the reservation sets.
    #[account(
        mut,
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = funding_collateral.bump,
    )]
    pub funding_collateral: Box<Account<'info, FundingCollateral>>,
    pub settler: Signer<'info>,
    /// CHECK: Vega's data-less PDA that signs the CPI; vega-liquidity accepts
    /// only the caller its config names (checked here before the CPI too).
    #[account(
        seeds = [VEGA_LIQUIDITY_CALLER_SEED],
        bump,
    )]
    pub liquidity_caller: UncheckedAccount<'info>,
    /// CHECK: the vega-liquidity program of this build.
    #[account(
        address = vega_liquidity::ID @ SettlementError::LiquidityBinding,
        executable,
    )]
    pub liquidity_program: UncheckedAccount<'info>,
    /// CHECK: vega-liquidity's config; checked by `debt_margin::load_line_accounts`.
    pub liquidity_config: UncheckedAccount<'info>,
    /// CHECK: the debt pool of the root's USDaf mint; checked by
    /// `debt_margin::load_line_accounts`.
    #[account(mut)]
    pub debt_pool: UncheckedAccount<'info>,
    /// CHECK: the trader's line record at its canonical address; checked by
    /// `debt_margin::load_line_accounts`.
    #[account(mut)]
    pub borrow_record: UncheckedAccount<'info>,
    /// The trader's cross cash in this pool: its hold refuses the
    /// reservation, and the reservation advances its `health_seq`.
    #[account(
        mut,
        seeds = [crate::constants::FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, crate::state::funding::FundingCash>>,
}

/// Raises the trader's funded reservation to `target_reserved` USDaf atoms.
///
/// Checks, in order: the settler (an account constraint, so first:
/// `UnauthorizedSubmitter`, also while none is set) and the other account
/// constraints; funding domain; global pause, then soft pause
/// (`Paused`); supported root, pool of `epoch`, trader and collateral list
/// bound (`Binding`, `CollateralBinding`); vega-liquidity accounts canonical
/// and naming Vega's caller (`LiquidityBinding`); consent present (`NoConsent`) and
/// not expired (`ConsentExpired`); the line unbound, bound to this pool or
/// empty (`LinePoolMismatch`); `target_reserved` above R
/// (`NothingToReserve`); the increase at least vega-liquidity's
/// `min_reserve_step` unless 0 (`ReserveStepTooSmall`). Then CPI
/// `reserve_line(target − R)` with the consent's `seq`, and the record must
/// hold R = `target_reserved` afterwards (`CreditLineMismatch`). Binds the
/// line to this pool (an unbound or empty one), and sets the trader's debt
/// marker.
pub fn reserve_credit_line(
    ctx: Context<ReserveCreditLine>,
    epoch: u64,
    target_reserved: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    // Refused while the account is held for liquidation or locked in an
    // event: the action would bump `health_seq`.
    ctx.accounts.cash.require_not_held(Clock::get()?.unix_timestamp)?;
    let a = &ctx.accounts;
    require!(!a.vega_state.global_pause, VegaError::Paused);
    require!(!a.vega_state.paused, VegaError::Paused);
    bind_line_root(
        &a.vega_state,
        &a.pool,
        &a.trader_account,
        &a.funding_collateral,
        epoch,
    )?;
    let trader = a.trader_account.key();
    let line = debt_margin::load_line_accounts(
        &a.vega_state.settlement_mint,
        &trader,
        &a.liquidity_caller.key(),
        &a.liquidity_config,
        &a.debt_pool,
        &a.borrow_record,
    )?;
    let consent = debt_margin::load_consent(
        &a.borrow_consent,
        &a.vega_state.key(),
        &trader,
        &a.trader_account.owner,
    )?
    .ok_or_else(|| error!(CreditLineError::NoConsent))?;
    let now = Clock::get()?.unix_timestamp;
    require!(!consent.expired(now), CreditLineError::ConsentExpired);
    let pool = a.pool.key();
    let empty = debt_margin::line_empty(&line, now)?;
    debt_margin::require_line_pool(Some(&consent), &pool, empty)?;
    // A consent always creates its record, so no record means R = 0 and
    // vega-liquidity refuses the reservation with its own code.
    let before = line.record.as_ref().map_or(0, |r| r.reserved);
    let amount = reserve_amount(
        before,
        target_reserved,
        line.config.line_params.min_reserve_step,
    )?;
    let cpi = LineCpi {
        program: &a.liquidity_program,
        config: &a.liquidity_config,
        caller: &a.liquidity_caller,
        caller_bump: ctx.bumps.liquidity_caller,
        debt_pool: &a.debt_pool,
        trader_account: AsRef::<AccountInfo>::as_ref(&*a.trader_account),
        borrow_record: &a.borrow_record,
    };
    cpi.reserve(amount, consent.seq, ReserveReason::PreTrade)?;
    cpi.require_reserved(target_reserved)?;
    debt_margin::bind_line_pool(&a.borrow_consent, &consent, &pool)?;
    ctx.accounts.funding_collateral.has_debt = true;
    emit!(CreditLineChanged {
        trader_account: trader,
        reason: CreditLineChangeReason::PreTrade,
        before,
        after: target_reserved,
        floor: 0,
        equity_after: 0,
        threshold: 0,
    });
    // Changes the line the health snapshot read: any taken before is void.
    ctx.accounts.cash.bump_health_seq()?;
    Ok(())
}
