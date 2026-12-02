//! `escalate_liquidation`: the governed escape for a liquidation event that
//! has stopped making progress (a market whose prices stay unusable, a
//! removed market, a case a transaction limit missed, a lot nobody buys).
//!
//! Signed by the config authority (the timelocked config Squads on mainnet),
//! never by the liquidation key, so the escape is a slow, visible act and
//! not a keeper routine. It is due only once the event has made no progress
//! for the policy's `escape_after_secs` (0 turns the escape off); a refused
//! step never counts as progress. The global pause stops it; the soft pause
//! does not (no liquidation step reads it). It moves no tokens, sets no
//! price, opens or closes no position and forgives no liability.
//!
//! - `CloseStranded` ends the event as it stands: every open event lot is
//!   cancelled (its unsold units back to the trader's free collateral; a lot
//!   whose proceeds are locked is refused, `ProceedsLocked`), the event's
//!   demand leaves every round, its unspent budget leaves the fund's open
//!   budgets and is carried on the cash account (`carried_budget`), so a
//!   later event of the account can never draw a fresh budget by cycling
//!   begin and escape. The lock and any hold are cleared, `health_seq`
//!   advances and the event closes, rent to its payer. Positions, the pending
//!   loss and the debt stay exactly as they are; the event's per-fill fee
//!   not yet collected joins `liquidation_fee_owed`, as a finish leaves it.
//!   Refused while collateral recovered for the event backs part of the
//!   pending loss (`RecoveredLossPending`): that loss must leave through the
//!   recovery's own exits first, or a later event's insurance could pay it a
//!   second time; and while any recovered unit still backs the event
//!   (`RecoveredUnitsBacking`), since a closed event could never restore or
//!   release it; and, as the finish, while at Sale restored collateral
//!   still owes the insurance fund, loss ADL or the lenders and the trader
//!   holds units that could pay them (`RestoredClaimsDue`): a liquidation
//!   lot sells them, or an unsellable mint is recovered and released.
//! - `ReleaseMarket { market }` drops one market from the event: its demand
//!   leaves the round and its `remaining` becomes 0, so no liquidation fill
//!   or position ADL runs there (`ExceedsRemaining`), and the stage
//!   conditions that need the account flat then mean flat in every market
//!   not released. The position stays open and live. Due only while the
//!   market's prices are unusable now (mark or safety feed stale, out of
//!   confidence or diverging, the market inactive or halted) or the market
//!   has left the policy; a market already released is `EscapeNotDue`.
//!   `last_progress_ts` is not moved: a release is not progress, so several
//!   dead markets can be released one after another.
//!
//! Remaining accounts:
//! - `CloseStranded`: one (`PerpMarket`, round) pair per market the event
//!   still counts demand on, in the event's order; then, while the event has
//!   open lots, vega-liquidity's program, Vega's caller PDA and its config,
//!   and per open lot in the event's order the lot (writable) and its rent
//!   payer (writable). A rent payer may also be the event's payer or another
//!   lot's: vega-liquidity binds it to the payer its lot recorded.
//! - `ReleaseMarket`: the market's `PerpMarket`; while the market is in the
//!   policy, its mark feed and the policy row's safety feed; then, while the
//!   event counts demand there, the market's round (writable).
//!
//! Settlement rate: the `rate` accounts come after the fixed accounts. The
//! escape converts no value; it reads the pending loss at the protective
//! reading, or while the rate is Broken with the shares valued at 0 (the
//! USD part and the carry: an upper bound, so the recovered-loss gate errs
//! toward waiting), so a stalled event ends without a reading. A refused rate
//! account is `RateSourceInvalid` (9220), an absent one
//! `SettlementRateUnavailable` (8000).
use crate::constants::{
    CASH_POOL_SEED, FUNDING_CASH_SEED, FUNDING_COLLATERAL_SEED, INSURANCE_FUND_SEED,
    LIQUIDATION_POLICY_SEED, PROTOCOL_CONFIG_SEED, VEGA_STATE_SEED,
};
use crate::{
    clearing_core::ClearingError,
    errors::{LiquidationError, LiquidationRecoveryError, VegaError},
    events::LiquidationEscalated,
    instructions::auction::liquidation_sale::restored_claims_hold_the_event,
    instructions::collateral::collateral_value::require_collateral_list,
    instructions::liquidation::configure_liquidation_policy::load_market,
    instructions::liquidation::event_steps::{
        fee_due_after_event, load_event, remove_all_demand,
        remove_market_demand, require_distinct_but_rent_payers, DEMAND_REMOVAL_ACCOUNTS,
    },
    instructions::liquidation::health_snapshot::require_cash,
    instructions::liquidation::rate_paths::{pending_loss_atoms, pending_loss_atoms_without_shares},
    // The `__client_accounts_*` / `__cpi_client_accounts_*` modules Anchor
    // generates for the nested `rate` group must be in scope here.
    instructions::settlement::rate_accounts::{
        SettlementRateAccounts, SettlementRateAccountsBumps,
        __client_accounts_settlement_rate_accounts, __cpi_client_accounts_settlement_rate_accounts,
    },
    instructions::liquidation::liquidation_round::read_prices,
    instructions::settlement::funded_health::is_error,
    state::{
        config::{ProtocolConfig, PROTOCOL_CONFIG_VERSION},
        funding::{CashPool, FundingCash},
        market_rules::{read_rules, MarketStatus},
        FundingCollateral, InsuranceFund, LiquidationEvent, LiquidationPolicy, TraderAccount,
        VegaState,
    },
};
use crate::utils::close::close_account;
use anchor_lang::prelude::*;
// The lot cancel on an escape: the full build's only (the core build opens no lot).
#[cfg(feature = "borrow-auction")]
use crate::{
    errors::SettlementError,
    instructions::auction::liquidation_sale::{cancel_event_lots, require_event_lot_accounts},
    instructions::auction::{require_auction_config, LotCpi},
    instructions::debt::debt_margin,
};
#[cfg(feature = "borrow-auction")]
use vega_liquidity::constants::VEGA_LIQUIDITY_CALLER_SEED;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

/// vega-liquidity's program, Vega's caller PDA and its config, for the lot
/// cancels of `CloseStranded`.
pub const ESCAPE_LOT_CPI_ACCOUNTS: usize = 3;

/// What the escape does. Append-only: the Borsh tag is the variant index.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum EscalateAction {
    CloseStranded,
    ReleaseMarket { market: Pubkey },
}

impl EscalateAction {
    fn tag(&self) -> u8 {
        match self {
            Self::CloseStranded => 0,
            Self::ReleaseMarket { .. } => 1,
        }
    }
}

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct EscalateLiquidation<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    #[account(
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        seeds = [LIQUIDATION_POLICY_SEED, vega_state.key().as_ref(), pool.key().as_ref()],
        bump = policy.bump,
    )]
    pub policy: Box<Account<'info, LiquidationPolicy>>,
    /// Writable: `CloseStranded` takes the event's unspent budget off its
    /// open budgets.
    #[account(
        mut,
        seeds = [INSURANCE_FUND_SEED, pool.key().as_ref()],
        bump = fund.bump,
    )]
    pub fund: Box<Account<'info, InsuranceFund>>,
    pub trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    /// CHECK: the trader's open event, loaded and bound to the lock in the
    /// handler, so a closed or another event is `EventMismatch`.
    #[account(mut)]
    pub event: UncheckedAccount<'info>,
    /// CHECK: receives the event's rent on `CloseStranded`; must be the
    /// event's payer, checked in the handler against the loaded event.
    #[account(mut)]
    pub payer: UncheckedAccount<'info>,
    /// The trader's collateral list: a cancelled lot's unsold units return
    /// to it.
    #[account(
        mut,
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = funding_collateral.bump,
    )]
    pub funding_collateral: Box<Account<'info, FundingCollateral>>,
    /// The config authority (`VegaState.authority`).
    #[account(
        constraint = authority.key() == vega_state.authority @ LiquidationError::WrongAuthority,
    )]
    pub authority: Signer<'info>,
    /// The settlement rate the escape reads the pending loss at.
    pub rate: SettlementRateAccounts<'info>,
}

/// Whether the escape is due: enabled (`escape_after_secs` > 0) and no
/// progress for at least that long. Returns the seconds since progress.
pub(crate) fn escape_due(last_progress_ts: i64, escape_after_secs: u32, now: i64) -> Result<i64> {
    let stalled = now.checked_sub(last_progress_ts).ok_or_else(overflow)?;
    require!(
        escape_after_secs > 0 && stalled >= i64::from(escape_after_secs),
        LiquidationError::EscapeNotDue
    );
    Ok(stalled)
}

/// Whether `e` says only that the market's prices cannot be used now (a
/// stale, wide or diverging feed, or the market inactive): a wrong account
/// keeps its own error.
fn price_unusable(e: &Error) -> bool {
    let Error::AnchorError(x) = e else {
        return false;
    };
    [
        Error::from(LiquidationError::PriceInvalid),
        Error::from(LiquidationError::SafetyDivergence),
        Error::from(VegaError::MarketNotActive),
    ]
    .into_iter()
    .any(|known| is_error(x, known))
}

/// Whether `CloseStranded` must wait as the finish and Sale → Closed do
/// (`RestoredClaimsDue`): the event is at Sale and collateral a restore
/// gave back still owes the insurance fund, loss ADL or the lenders while
/// the trader holds units that could pay them. The escape reads no line
/// accounts, so the lenders' part is the event's recorded write-off not yet
/// recovered (at least the live figure the finish caps it at).
pub(crate) fn stranded_close_waits_for_restored_claims(
    event: &LiquidationEvent,
    list: &FundingCollateral,
) -> Result<bool> {
    Ok(event.stage == crate::state::LiquidationStage::Sale
        && restored_claims_hold_the_event(list, event, None)?)
}

pub fn escalate_liquidation<'info>(
    ctx: Context<'_, '_, '_, 'info, EscalateLiquidation<'info>>,
    epoch: u64,
    action: EscalateAction,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let remaining = ctx.remaining_accounts;
    let a = ctx.accounts;
    let root = a.vega_state.key();
    let pool = a.pool.key();
    let trader = a.trader_account.key();
    a.pool.require_binding(epoch, &root)?;
    require!(
        a.config.version == PROTOCOL_CONFIG_VERSION && a.policy.pool == pool && a.fund.pool == pool,
        ClearingError::Binding
    );
    require_cash(&a.cash, &pool, epoch, &trader)?;
    require!(!a.vega_state.global_pause, VegaError::Paused);
    let mut event: Box<LiquidationEvent> =
        load_event(&a.event.to_account_info(), &trader, &pool, &a.cash)?;
    require_collateral_list(&a.funding_collateral, pool, epoch, trader)?;
    let now = Clock::get()?.unix_timestamp;
    // The escape converts no value (the unspent budget returns as share
    // atoms, the fee owed stays USD): it reads only the pending loss. So it
    // runs while the reading is Broken, with the shares valued at 0 (an
    // upper bound on the loss); the rate accounts are still checked.
    let loss_rate = a.rate.read(&root)?.loss_read_rate()?;
    let stalled = escape_due(event.last_progress_ts, a.policy.escape_after_secs, now)?;
    // The lots' rent payers may repeat the event's payer or each other.
    let lot_accounts = match &action {
        EscalateAction::CloseStranded => event.lots.len().saturating_mul(2).min(remaining.len()),
        EscalateAction::ReleaseMarket { .. } => 0,
    };
    require_distinct_but_rent_payers(&a.to_account_infos(), remaining, lot_accounts)?;
    let pending_loss = match loss_rate {
        Some(rate) => pending_loss_atoms(&a.cash, rate)?,
        None => pending_loss_atoms_without_shares(&a.cash)?,
    };
    #[cfg(feature = "borrow-auction")]
    let event_key = a.event.key();

    match action {
        EscalateAction::ReleaseMarket { market } => {
            let at = event
                .markets
                .iter()
                .position(|m| m.market == market)
                .ok_or_else(|| error!(LiquidationError::EventMismatch))?;
            require!(!event.markets[at].released, LiquidationError::EscapeNotDue);
            let row = a.policy.row(&market).copied();
            let feeds = if row.is_some() { 2 } else { 0 };
            let counted = event.markets[at].demand_counted;
            require!(
                remaining.len() == 1 + feeds + usize::from(counted),
                LiquidationError::DemandAccountsIncomplete
            );
            let market_ai = &remaining[0];
            if let Some(row) = row {
                // The market is still listed: release only while its prices
                // cannot be used now, re-read here.
                let m = load_market(market_ai, &market, &root)?;
                // Both feeds are the market's own before either is read, so
                // a substituted feed can never pass for an unusable price.
                require!(
                    remaining[1].key() == m.oracle
                        && remaining[2].key() == row.safety_feed
                        && crate::oracle_feed::is_feed_account(&remaining[2]),
                    ClearingError::Binding
                );
                let halted =
                    read_rules(&market_ai.try_borrow_data()?)?.status == MarketStatus::Halted;
                if !halted {
                    match read_prices(&remaining[1], &remaining[2], &m, &row, market, root, now) {
                        Ok(_) => return err!(LiquidationError::EscapeNotDue),
                        Err(e) if price_unusable(&e) => {}
                        Err(e) => return Err(e),
                    }
                }
            }
            let event_seq = event.event_seq;
            let entry = &mut event.markets[at];
            if counted {
                remove_market_demand(
                    entry,
                    &pool,
                    event_seq,
                    market_ai,
                    &remaining[1 + feeds],
                    now,
                )?;
            } else {
                require!(
                    market_ai.key() == market,
                    LiquidationError::RoundAccountMismatch
                );
            }
            entry.remaining = 0;
            entry.released = true;
            crate::instructions::liquidation::event_steps::store_event(
                &a.event.to_account_info(),
                &event,
            )?;
            emit!(LiquidationEscalated {
                trader_account: trader,
                pool,
                event_seq: event.event_seq,
                action: action.tag(),
                market,
                stage: event.stage as u8,
                residual: event.totals.residual,
                carried_budget: a.cash.carried_budget,
                pending_loss,
                stalled_secs: stalled,
                lots_cancelled: 0,
                fee_owed_carried: 0,
            });
            Ok(())
        }
        EscalateAction::CloseStranded => {
            require!(
                a.payer.key() == event.payer,
                LiquidationError::EventMismatch
            );
            // A loss that collateral recovered for this event backs leaves
            // only through the recovery's own exits.
            require!(
                pending_loss.min(event.recovered_value) == 0,
                LiquidationError::RecoveredLossPending
            );
            // Nor while any recovered unit still waits for its exit: closed,
            // the event could never restore or release it.
            require!(
                event.backing_records == 0,
                LiquidationRecoveryError::RecoveredUnitsBacking
            );
            // Nor while restored collateral still owes the fund, loss ADL or
            // the lenders and the trader holds units that could pay them:
            // closed, the event would leave those units with the trader.
            require!(
                !stranded_close_waits_for_restored_claims(&event, &a.funding_collateral)?,
                LiquidationRecoveryError::RestoredClaimsDue
            );
            require!(!event.sale.locked(), LiquidationError::ProceedsLocked);
            let counted = event.markets.iter().filter(|m| m.demand_counted).count();
            let pairs = DEMAND_REMOVAL_ACCOUNTS
                .checked_mul(counted)
                .ok_or_else(overflow)?;
            require!(
                remaining.len() >= pairs,
                LiquidationError::DemandAccountsIncomplete
            );
            let (demand, tail) = remaining.split_at(pairs);
            // The core build opens no lot, so it compiles no lot CPI.
            #[cfg(not(feature = "borrow-auction"))]
            let lots_cancelled = {
                require!(event.lots.is_empty(), LiquidationError::LotsStillOpen);
                require!(tail.is_empty(), LiquidationError::LotAccountMismatch);
                0
            };
            #[cfg(feature = "borrow-auction")]
            let lots_cancelled = if event.lots.is_empty() {
                require!(tail.is_empty(), LiquidationError::LotAccountMismatch);
                0
            } else {
                require!(
                    tail.len() >= ESCAPE_LOT_CPI_ACCOUNTS,
                    LiquidationError::LotsStillOpen
                );
                let (prefix, lot_accounts) = tail.split_at(ESCAPE_LOT_CPI_ACCOUNTS);
                require_event_lot_accounts(&event, lot_accounts)?;
                let [program, caller, config] = prefix else {
                    return err!(LiquidationError::LotsStillOpen);
                };
                let (caller_key, caller_bump) =
                    Pubkey::find_program_address(&[VEGA_LIQUIDITY_CALLER_SEED], &crate::ID);
                require!(
                    program.key() == debt_margin::liquidity_program()
                        && program.executable
                        && caller.key() == caller_key,
                    SettlementError::LiquidityBinding
                );
                require_auction_config(config, &a.vega_state.settlement_mint, &caller_key)?;
                cancel_event_lots(
                    &mut event,
                    &event_key,
                    &trader,
                    &mut a.funding_collateral,
                    lot_accounts,
                    &LotCpi {
                        program,
                        config,
                        caller,
                        caller_bump,
                    },
                )?
            };
            remove_all_demand(&mut event, demand, now)?;
            let unspent = event.budget.checked_sub(event.spent).ok_or_else(overflow)?;
            a.fund.open_budget_total = a
                .fund
                .open_budget_total
                .checked_sub(unspent)
                .ok_or_else(overflow)?;
            a.cash.carried_budget = unspent;
            // The per-fill fee the event accrued and did not collect stays
            // owed, junior, as a finish leaves what it cannot collect.
            let owed_before = a.cash.liquidation_fee_owed;
            a.cash.liquidation_fee_owed = fee_due_after_event(owed_before, &event.totals)?;
            let fee_owed_carried = a
                .cash
                .liquidation_fee_owed
                .checked_sub(owed_before)
                .ok_or_else(overflow)?;
            a.cash.end_lock(now);
            a.cash.hold_until_ts = 0;
            a.cash.bump_health_seq()?;
            emit!(LiquidationEscalated {
                trader_account: trader,
                pool,
                event_seq: event.event_seq,
                action: action.tag(),
                market: Pubkey::default(),
                stage: event.stage as u8,
                residual: event.totals.residual,
                carried_budget: unspent,
                pending_loss,
                stalled_secs: stalled,
                lots_cancelled,
                fee_owed_carried,
            });
            close_account(&a.event.to_account_info(), &a.payer.to_account_info())
        }
    }
}

#[cfg(test)]
mod tests;
