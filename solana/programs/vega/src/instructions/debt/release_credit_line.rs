//! `release_credit_line`: after a settlement, a confirmed cancel or a
//! confirmed expiry, the settler lowers the trader's funded reservation R to
//! the target its modeled funding test chose. The chain enforces the two
//! tests it can evaluate: R stays at or above the funding floor (the
//! trader's uncovered cross loss, which a draw on R must still be able to
//! cover), and cross equity with R at the target meets cross initial
//! margin. Either failing keeps R, whether or not the release changes
//! equity.
//!
//! Settler only (`ProtocolConfig.settler`, refused while unset); the trader
//! cannot release. Refused under the global pause only: a release frees pool
//! cash and adds no risk, so the soft pause does not apply. A market or
//! collateral price that cannot be used now refuses (`PriceUnavailable`):
//! the release is never judged on a price nobody can see.
//!
//! The line belongs to the cash pool its first reservation or draw bound
//! it to; a release from another pool is refused (`LinePoolMismatch`). A
//! release that leaves the line owing nothing (principal, interest, fee)
//! and holding no reservation clears the trader's debt marker
//! (`DebtMarkerCleared`), as a deposit does.
//!
//! While the consent is absent or expired no draw can use R, so the floor is
//! 0; the margin test still applies.
//!
//! The trader's cash is valued at the settlement rate (the rate accounts,
//! after `borrow_record`): the reading's rate, the guarded rate when Valid
//! and the (lower) read in Alarm, so neither test counts the shares above
//! what they are worth; a Broken reading refuses
//! (`SettlementRateUnavailable`). The floor is the uncovered loss at that
//! rate (`usd + floor(shares × R)` below zero, rounded against the trader).
//!
//! Remaining accounts: one (PerpMarket, oracle, FundingMarket) triple per
//! position, sorted by market (the PerpMarket and oracle may be writable,
//! as a bundled fill makes the filled market; `MarketReads::Cover`); then,
//! while collateral counts for margin, one (CollateralAsset, price account)
//! pair per held mint, sorted by mint. A market and a collateral token may
//! share one price feed; no other account may appear twice.
use crate::constants::{TRADER_SEED, VEGA_STATE_SEED};
use crate::{
    clearing_core::ClearingError,
    errors::{CreditLineError, SettlementError, VegaError},
    events::{CreditLineChangeReason, CreditLineChanged, DebtMarkerCleared},
    instructions::admin::clearing_funding_state::CASH_POOL_SEED,
    instructions::collateral::collateral_value::{balance_values, read_quotes_priced},
    instructions::debt::credit_line::{
        bind_line_root, release_amount, release_floor_at, require_release_allowed, LineCpi,
    },
    instructions::debt::debt_margin::{self, atoms_to_cash, LineAccounts, LineMargin},
    instructions::settlement::claim_pending_gain::bind_trader_state,
    instructions::settlement::funded_health::{
        cross_initial_margin, price_unavailable, require_distinct_except_feeds,
        require_withdrawal_portfolio, CrossMargin, MarketReads,
    },
    instructions::liquidation::rate_paths::usd_state,
    instructions::settlement::rate_accounts::{
        SettlementRateAccounts, SettlementRateAccountsBumps,
        __client_accounts_settlement_rate_accounts, __cpi_client_accounts_settlement_rate_accounts,
    },
    state::{
        funding::{FundingCash, FundingCompartmentCarry, CashPool, FundingPortfolio},
        FundingCollateral, ProtocolConfig, TraderAccount, VegaState, BORROW_CONSENT_SEED,
        FUNDING_COLLATERAL_SEED, PROTOCOL_CONFIG_SEED,
    },
};
use anchor_lang::prelude::*;
use vega_liquidity::constants::VEGA_LIQUIDITY_CALLER_SEED;

#[derive(Accounts)]
pub struct ReleaseCreditLine<'info> {
    /// The protocol root (global pause, USDaf mint).
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    /// The root's protocol config: only its settler may release; its
    /// `collateral_margin` and `collateral_recognition` shape the margin test.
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
    /// The trader whose line is released.
    #[account(
        seeds = [TRADER_SEED, trader_account.owner.as_ref(), &trader_account.account_index.to_le_bytes()],
        bump = trader_account.bump,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    /// CHECK: the owner's standing consent at its canonical address (an empty
    /// system account when there is none); read by `debt_margin::load_consent`.
    #[account(
        seeds = [BORROW_CONSENT_SEED, vega_state.key().as_ref(), trader_account.key().as_ref()],
        bump,
    )]
    pub borrow_consent: UncheckedAccount<'info>,
    /// The trader's collateral list in this pool: the collateral the margin
    /// test counts, and the debt marker a release to nothing clears.
    #[account(
        mut,
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = funding_collateral.bump,
    )]
    pub funding_collateral: Box<Account<'info, FundingCollateral>>,
    /// The trader's cross cash: its negative part is the uncovered loss that
    /// sets the funding floor. Binding checked by `bind_trader_state`.
    /// Writable: the release advances `health_seq`.
    #[account(mut)]
    pub cash: Box<Account<'info, FundingCash>>,
    /// The trader's positions, for the margin test.
    pub portfolio: Box<Account<'info, FundingPortfolio>>,
    /// CHECK: the portfolio's compartment carry companion, checked by
    /// `bind_trader_state` (an empty system account for a version-2 portfolio).
    pub compartment: UncheckedAccount<'info>,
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
    /// The settlement rate the trader's cash is valued at (read-only).
    pub rate: SettlementRateAccounts<'info>,
}

/// Cross equity and cross initial margin with R at `target`, the cash
/// valued at `rate`. The line owes what the record owes now and recognizes
/// collateral up to P + `target`.
/// Every account is bound first; then a market price or funding index, and
/// then a counting collateral price, that cannot be used now refuses
/// (`PriceUnavailable`). An isolated leg is read and bound but does not take
/// part (the line backs cross only).
#[inline(never)]
fn margin_after_release(
    a: &ReleaseCreditLine,
    remaining: &[AccountInfo],
    carry: Option<&FundingCompartmentCarry>,
    line: &LineAccounts,
    target: u64,
    now: i64,
    rate: u64,
) -> Result<CrossMargin> {
    let p = &a.portfolio;
    require_withdrawal_portfolio(p, carry)?;
    let markets_end = 3 * usize::from(p.state.position_count);
    require!(remaining.len() >= markets_end, ClearingError::Dependencies);
    // While collateral counts, all of it counts here (a flat trader too):
    // it is what the line recognizes.
    let balances = if a.config.collateral_margin {
        a.funding_collateral.balances.clone()
    } else {
        Vec::new()
    };
    let mints: Vec<Pubkey> = balances.iter().map(|b| b.mint).collect();
    let (quotes, all_priced) =
        read_quotes_priced(a.vega_state.key(), &mints, &remaining[markets_end..], now)?;
    let values = balance_values(&quotes, &balances, None)?;
    let (debt, principal) = match line.record.as_ref() {
        Some(r) => (
            atoms_to_cash(debt_margin::current_owed(&line.config, &line.pool, r, now)?)?,
            r.principal_outstanding,
        ),
        None => (0, 0),
    };
    let recognition = a.config.collateral_recognition;
    let cash = usd_state(&a.cash, rate)?;
    let after = LineMargin {
        debt,
        principal,
        reserved: target,
        recognition,
    };
    let margin = cross_initial_margin(
        a.vega_state.key(),
        a.pool.key(),
        p,
        cash,
        carry,
        &remaining[..markets_end],
        &values,
        &after,
        false,
        MarketReads::Cover,
        now,
    )
    .map_err(|e| {
        if price_unavailable(&e) {
            error!(CreditLineError::PriceUnavailable)
        } else {
            e
        }
    })?;
    require!(all_priced, CreditLineError::PriceUnavailable);
    Ok(margin)
}

/// After the release CPI: whether the line owes nothing (principal,
/// interest and fee to `now`; the CPI accrued it) and holds `target` = 0,
/// and whether no record exists. Kept out of line so its line accounts do
/// not grow the handler's frame.
#[inline(never)]
fn line_empty_after_release(
    a: &ReleaseCreditLine,
    trader: &Pubkey,
    target: u64,
    now: i64,
) -> Result<(bool, bool)> {
    let after = Box::new(debt_margin::load_line_accounts(
        &a.vega_state.settlement_mint,
        trader,
        &a.liquidity_caller.key(),
        &a.liquidity_config,
        &a.debt_pool,
        &a.borrow_record,
    )?);
    let owed = match after.record.as_ref() {
        Some(r) => debt_margin::current_owed(&after.config, &after.pool, r, now)?,
        None => 0,
    };
    Ok((
        !debt_margin::line_marks_debt(owed, target),
        after.record.is_none(),
    ))
}

/// Lowers the trader's funded reservation to `target_reserved` USDaf atoms.
///
/// Checks, in order: the settler (an account constraint, so first:
/// `UnauthorizedSubmitter`, also while none is set) and the other account
/// constraints; funding domain; global pause (`Paused`); supported root,
/// pool of `epoch`, trader, collateral list and trader state bound
/// (`Binding`, `CollateralBinding`, `SettlementBinding`); no account passed
/// twice, price feeds excepted (`Dependencies`); vega-liquidity accounts
/// canonical and naming Vega's caller (`LiquidityBinding`); the consent, if
/// any, this root's and trader's (`Binding`) and the line unbound or bound
/// to this pool (`LinePoolMismatch`); the rate accounts and a Valid or
/// Alarm reading (`RateSourceInvalid`, `SettlementRateUnavailable`);
/// `target_reserved` below R
/// (`NothingToRelease`); every market and collateral account bound, then
/// every market and counting collateral price usable now
/// (`PriceUnavailable`); R stays at or above the funding floor
/// (`ReleaseBelowFloor`); cross equity with R = `target_reserved` meets
/// cross initial margin, always
/// (`ReleaseFailsMargin`). Then CPI `release_line(R − target)`, and the
/// record must hold R = `target_reserved` afterwards (`CreditLineMismatch`).
/// Clears the debt marker when the line then owes nothing and holds no
/// reservation.
pub fn release_credit_line<'info>(
    ctx: Context<'_, '_, '_, 'info, ReleaseCreditLine<'info>>,
    epoch: u64,
    target_reserved: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    // Refused while the account is held for liquidation or locked in an
    // event: the action would bump `health_seq` (or add risk).
    ctx.accounts.cash.require_not_held(Clock::get()?.unix_timestamp)?;
    let remaining = ctx.remaining_accounts;
    let a = &ctx.accounts;
    require!(!a.vega_state.global_pause, VegaError::Paused);
    bind_line_root(
        &a.vega_state,
        &a.pool,
        &a.trader_account,
        &a.funding_collateral,
        epoch,
    )?;
    let trader = a.trader_account.key();
    let companion = bind_trader_state(
        a.pool.key(),
        epoch,
        trader,
        &a.cash,
        &a.portfolio,
        &a.compartment,
    )?;
    require_distinct_except_feeds(
        &a.to_account_infos(),
        remaining,
        usize::from(a.portfolio.state.position_count),
    )?;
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
    )?;
    // A release needs R > 0, so the line is never empty here: another
    // pool's line is always refused.
    debt_margin::require_line_pool(consent.as_ref(), &a.pool.key(), false)?;
    let rate = a.rate.read(&a.vega_state.key())?.protective()?;
    let before = line.record.as_ref().map_or(0, |r| r.reserved);
    let amount = release_amount(before, target_reserved)?;
    let now = Clock::get()?.unix_timestamp;
    let margin = margin_after_release(
        a,
        remaining,
        companion.as_deref(),
        &line,
        target_reserved,
        now,
        rate,
    )?;
    let consent_live = consent.is_some_and(|c| !c.expired(now));
    let floor = release_floor_at(&a.cash, rate, consent_live)?;
    require_release_allowed(target_reserved, floor, margin)?;
    let cpi = LineCpi {
        program: &a.liquidity_program,
        config: &a.liquidity_config,
        caller: &a.liquidity_caller,
        caller_bump: ctx.bumps.liquidity_caller,
        debt_pool: &a.debt_pool,
        trader_account: AsRef::<AccountInfo>::as_ref(&*a.trader_account),
        borrow_record: &a.borrow_record,
    };
    cpi.release(amount)?;
    cpi.require_reserved(target_reserved)?;
    let pool = a.pool.key();
    let (empty, record_closed) = line_empty_after_release(a, &trader, target_reserved, now)?;
    if empty && a.funding_collateral.has_debt {
        ctx.accounts.funding_collateral.has_debt = false;
        emit!(DebtMarkerCleared {
            pool,
            trader_account: trader,
            record_closed,
        });
    }
    emit!(CreditLineChanged {
        trader_account: trader,
        reason: CreditLineChangeReason::SettlerRelease,
        before,
        after: target_reserved,
        floor,
        equity_after: margin.equity,
        threshold: margin.required,
    });
    // Can worsen health: any health snapshot taken before it is void.
    ctx.accounts.cash.bump_health_seq()?;
    Ok(())
}
