//! `loss_adl`: a liquidated trader's trading loss that insurance left
//! unpaid is covered by lowering a winner's unrealized profit. The winner's
//! entry moves toward the mark so its profit at any price falls by exactly
//! `amount`; its size and its settled cash do not change, and no position
//! is created for the trader. The liquidation key signs; the winner signs
//! nothing. No cash moves and no fee is charged.
//!
//! The trader's own queued gain is applied first (as the event cover and
//! insurance apply it). `amount` is at most the pending loss that collateral
//! recovered for the event does not back (`event_steps::unbacked_loss`) and
//! at most the winner's profit in the market in whole atoms, rounded down.
//!
//! The winner is another wallet than the trader's (any sub-account of it),
//! restricted or not (ADL is a protocol action, not new business for the
//! winner, so it reads no compliance state or registry record), it is
//! neither held before nor locked in a liquidation of its own (taking profit
//! from a weak account would push it toward its own liquidation), its leg is
//! a cross leg, and it has profit and equity above 0 (`AdlIneligible`). It is read through its
//! own fresh `HealthSnapshot` (`adl_party`). Winners are taken in ranking
//! order within the market and event (`AdlOrder`): a lower ADL score than
//! the last winner of that market, or an equal score and a higher key.
//!
//! Effects, all in this instruction: the trader's cash rises by `amount`
//! (its pending loss falls; the pool's aggregate cash with it; the
//! settlement ledger's recorded loss is reconciled; a quote credit, so every
//! snapshot reader counts it, and the event snapshot is rebased at the
//! step's rate on the shares held after it); the winner's basis rises by `amount` (cash
//! units), and so does the market book's; the market's and the root's open
//! interest follow the basis (an open-interest cap is not applied to a
//! forced levy); the winner's `adl_taken` in the market and the pool's
//! `adl_deferred_backing` rise by `amount`; the winner's `health_seq`
//! advances (its equity fell). Long and short exposure are unchanged, and
//! cash plus unrealized profit over all accounts is unchanged.
//!
//! After the event's recovered-collateral backing was released, the event's
//! held claim closes the remaining accounts (one, writable;
//! `recovery_claims`) and what this step covers raises its `adl_owed`: the
//! insurance fund takes it back from a later sale of the held units after
//! the lenders, so the winners' profit never ends up with the trader.
//!
//! Checks, all before anything is written: the account constraints; funding
//! domain; the liquidation key; the global pause (the soft pause does not
//! stop it); pool, config, policy and trader bound; the policy enabled, its
//! `loss_adl` bit clear and the market in it; the trader's event open and
//! at LossAdl; no position left open in a market the escape released
//! (`ReleasedPositionOpen`); settlement accounts bound; `amount` above 0 (`ZeroAmount`)
//! and within the loss (`AdlIneligible`); the mark fresh (`PriceInvalid`);
//! the winner eligible and in order; every account distinct
//! (`Dependencies`).
//!
//! Settlement rate: the `rate` accounts (`settlement_rate`, the staking
//! vault, the sUSDaf mint) come after the fixed accounts. The step runs at
//! the protective reading: the guarded rate when Valid, the (lower) read in
//! Alarm; while Broken it refuses with `SettlementRateUnavailable` (8000)
//! and writes nothing. A refused rate account is `RateSourceInvalid` (9220),
//! an absent one 8000.
use crate::constants::{
    CASH_POOL_SEED, FUNDING_BOOK_SEED, FUNDING_CASH_SEED, FUNDING_COLLATERAL_SEED,
    FUNDING_PORTFOLIO_SEED, LIQUIDATION_POLICY_SEED, PERP_MARKET_SEED, PROTOCOL_CONFIG_SEED,
    TRADER_SEED, VEGA_STATE_SEED,
};
use crate::{
    clearing_core::{next_oi, ClearingError, PositionEntry},
    errors::{LiquidationError, LiquidationRecoveryError, MarketRulesError, VegaError},
    events::LiquidationLossAdl,
    instructions::admin::clearing_funding_state::{bind_settlement, store_owned},
    instructions::collateral::collateral_value::require_collateral_list,
    instructions::debt::cover_pending_loss::net_own_gain,
    instructions::debt::debt_margin::atoms_to_cash,
    instructions::liquidation::adl_party::{
        adl_window, party_leg, rank_by_health_snapshot, rank_whole, require_other_wallet,
        whole_layout, PartyRank, SnapshotReads, WholeReads,
    },
    instructions::liquidation::event_steps::{
        load_event, released_leg_open, store_event, unbacked_loss,
    },
    instructions::liquidation::rate_paths::{apply_usd, pending_loss_atoms, usd_state, write_usd},
    // The `__client_accounts_*` / `__cpi_client_accounts_*` modules Anchor
    // generates for the nested `rate` group must be in scope here.
    instructions::settlement::rate_accounts::{
        SettlementRateAccounts, SettlementRateAccountsBumps,
        __client_accounts_settlement_rate_accounts, __cpi_client_accounts_settlement_rate_accounts,
    },
    instructions::liquidation::health_snapshot::{price_error, require_cash},
    instructions::liquidation::liquidation_fill::mark_and_safety,
    instructions::liquidation::liquidation_fill::require_party,
    instructions::liquidation::recovery_claims::{
        held_claim_accounts, load_held_claim, store_held_claim,
    },
    instructions::settlement::funded_health::index_for,
    math::clearing_funding::FundingCashState,
    math::liquidation::{
        check_adl_order, loss_adl_basis_shift, loss_adl_cap, AdlRank, Session,
    },
    math::ssort::SSort as _,
    state::{
        config::{ProtocolConfig, PROTOCOL_CONFIG_VERSION},
        funding::{CashPool, FundingBook, FundingCash, FundingPortfolio},
        market_rules::{read_rules, MarketStatus},
        trader_loss, FundingCollateral, FundingMarket, LiquidationPolicy, LiquidationStage,
        PerpMarket, PolicyMarket, TraderAccount, VegaState, PAUSE_LOSS_ADL,
    },
};
use anchor_lang::prelude::*;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct LossAdl<'info> {
    /// Writable: the winner's basis moves the root's open interest.
    #[account(
        mut,
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    /// Writable: aggregate cash and the deferred backing.
    #[account(
        mut,
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        seeds = [LIQUIDATION_POLICY_SEED, vega_state.key().as_ref(), pool.key().as_ref()],
        bump = policy.bump,
    )]
    pub policy: Box<Account<'info, LiquidationPolicy>>,
    /// The winner's market; writable: its open interest follows the basis.
    #[account(
        mut,
        seeds = [PERP_MARKET_SEED, &perp_market.market_index.to_le_bytes()],
        bump = perp_market.bump,
    )]
    pub perp_market: Box<Account<'info, PerpMarket>>,
    #[account(
        mut,
        seeds = [FUNDING_BOOK_SEED, pool.key().as_ref(), perp_market.key().as_ref()],
        bump = book.bump,
    )]
    pub book: Box<Account<'info, FundingBook>>,
    /// CHECK: the market's mark feed; owner, binding and freshness checked
    /// by `trusted_funded_market`.
    pub oracle: UncheckedAccount<'info>,
    /// CHECK: the policy row's safety feed, bound by `mark_and_safety`.
    pub safety_feed: UncheckedAccount<'info>,
    /// CHECK: the market's `FundingMarket` in this pool, bound by `index_for`.
    pub funding_market: UncheckedAccount<'info>,
    /// CHECK: the trader's open event, loaded and bound to its lock in the
    /// handler (`EventMismatch` otherwise).
    #[account(mut)]
    pub event: UncheckedAccount<'info>,
    #[account(
        seeds = [TRADER_SEED, trader_account.owner.as_ref(), &trader_account.account_index.to_le_bytes()],
        bump = trader_account.bump,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    /// CHECK: the trader's funding portfolio, bound by `bind_settlement`.
    pub portfolio: UncheckedAccount<'info>,
    /// CHECK: the portfolio's compartment carry companion, bound by
    /// `bind_settlement`.
    pub compartment: UncheckedAccount<'info>,
    /// CHECK: the trader's settlement account (its queued own gain, its
    /// recorded loss), bound by `bind_settlement`.
    #[account(mut)]
    pub settlement: UncheckedAccount<'info>,
    /// CHECK: the pool's settlement ledger, bound by `bind_settlement`.
    #[account(mut)]
    pub settlement_ledger: UncheckedAccount<'info>,
    #[account(
        seeds = [TRADER_SEED, winner_trader_account.owner.as_ref(), &winner_trader_account.account_index.to_le_bytes()],
        bump = winner_trader_account.bump,
    )]
    pub winner_trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), winner_trader_account.key().as_ref()],
        bump = winner_cash.bump,
    )]
    pub winner_cash: Box<Account<'info, FundingCash>>,
    #[account(
        mut,
        seeds = [FUNDING_PORTFOLIO_SEED, pool.key().as_ref(), winner_trader_account.key().as_ref()],
        bump = winner_portfolio.state.bump,
    )]
    pub winner_portfolio: Box<Account<'info, FundingPortfolio>>,
    #[account(
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), winner_trader_account.key().as_ref()],
        bump = winner_collateral.bump,
    )]
    pub winner_collateral: Box<Account<'info, FundingCollateral>>,
    /// CHECK: the winner's `HealthSnapshot` (read when the winner is too
    /// large to read whole), bound by `adl_party`.
    pub winner_health: UncheckedAccount<'info>,
    /// The liquidation key.
    pub signer: Signer<'info>,
    /// The settlement rate the step reads cash at.
    pub rate: SettlementRateAccounts<'info>,
}

/// Every account is distinct (`Dependencies`): the winner is never the
/// trader, and no account stands in for another.
fn require_distinct(a: &LossAdl, remaining: &[AccountInfo]) -> Result<()> {
    let mut keys: Vec<Pubkey> = a.to_account_infos().iter().map(|x| x.key()).collect();
    keys.extend(remaining.iter().map(|x| x.key()));
    keys.ssort();
    require!(
        keys.windows(2).all(|w| w[0] != w[1]),
        ClearingError::Dependencies
    );
    Ok(())
}

/// The winner's position with its basis raised by `shift`, refused when
/// that would flip the sign of its unrealized profit beyond what the order
/// check allowed (it cannot: `shift` is at most the profit).
pub(crate) fn shifted(entry: PositionEntry, shift: i128) -> Result<PositionEntry> {
    Ok(PositionEntry {
        basis_numerator: entry.basis_numerator.checked_add(shift).ok_or_else(overflow)?,
        ..entry
    })
}

/// The market's open interest per side and the root's total after the
/// winner's basis moved from `old` to `new`.
fn follow_open_interest(a: &mut LossAdl, old: PositionEntry, new: PositionEntry) -> Result<()> {
    let none = PositionEntry {
        market: old.market,
        ..PositionEntry::default()
    };
    let m = &a.perp_market;
    let long = next_oi(m.oi_long, [old, none], [new, none], true)?;
    let short = next_oi(m.oi_short, [old, none], [new, none], false)?;
    let before = m.oi_long.checked_add(m.oi_short).ok_or_else(overflow)?;
    let after = long.checked_add(short).ok_or_else(overflow)?;
    let total = a
        .vega_state
        .current_total_oi
        .checked_sub(before)
        .and_then(|t| t.checked_add(after))
        .ok_or_else(overflow)?;
    a.perp_market.oi_long = long;
    a.perp_market.oi_short = short;
    a.vega_state.current_total_oi = total;
    Ok(())
}

/// Accounts every loss-ADL transaction locks besides the winner's whole
/// read: the 25 named accounts (the three settlement-rate accounts
/// included), Vega's program and the compute budget program (the
/// liquidation key pays the fee).
pub(crate) const LOSS_ADL_FIXED_KEYS: usize = 27;

/// Whether a levy that moves the winner's entry from `entry` to `moved`
/// keeps the basis on the position's side. A short's basis moves toward 0
/// (its funding receivable can make its profit exceed its notional); at 0
/// or past it, the portfolio check and every health reader refuse the
/// position (they require the basis's sign to be the quantity's), so every
/// later fill of the winner would fail.
pub(crate) fn levy_keeps_basis_side(entry: PositionEntry, moved: PositionEntry) -> bool {
    entry.quantity != 0 && moved.basis_numerator.signum() == entry.quantity.signum()
}

/// The gates and bindings, then the market's own rules: not halted, the
/// session open (as every liquidation stage that reads a price).
#[inline(never)]
fn check_gates(a: &LossAdl, epoch: u64, now: i64) -> Result<PolicyMarket> {
    require!(
        a.config.is_liquidation_signer(&a.signer.key()),
        LiquidationError::NotLiquidationKey
    );
    require!(!a.vega_state.global_pause, VegaError::Paused);
    let root = a.vega_state.key();
    let (pool, trader, winner) = (a.pool.key(), a.trader_account.key(), a.winner_trader_account.key());
    a.pool.require_binding(epoch, &root)?;
    require!(
        a.config.version == PROTOCOL_CONFIG_VERSION
            && a.policy.pool == pool
            && a.trader_account.vega_state == root
            && a.winner_trader_account.vega_state == root,
        ClearingError::Binding
    );
    require_cash(&a.cash, &pool, epoch, &trader)?;
    require_party(&a.winner_cash, &a.winner_portfolio, &pool, epoch, &winner)?;
    require_collateral_list(&a.winner_collateral, pool, a.pool.epoch, winner)?;
    require!(a.policy.enabled, LiquidationError::PolicyDisabled);
    require!(
        a.policy.pause_bits & PAUSE_LOSS_ADL == 0,
        LiquidationError::StagePaused
    );
    let row = *a
        .policy
        .row(&a.perp_market.key())
        .ok_or_else(|| error!(LiquidationError::MarketNotInPolicy))?;
    let p = &a.policy;
    let rules = read_rules(&a.perp_market.to_account_info().try_borrow_data()?)?;
    require!(rules.status != MarketStatus::Halted, MarketRulesError::MarketHalted);
    let reopened = rules
        .status_changed_ts
        .checked_add(i64::from(p.reopen_delay_secs))
        .ok_or_else(overflow)?;
    require!(
        now >= reopened
            && row.session(p, now)? == Session::Open,
        LiquidationError::SessionClosed
    );
    Ok(row)
}

/// What the winner gives up, as checked and capped.
struct Levy {
    rank: PartyRank,
    old: PositionEntry,
    /// The trader's credit and the winner's basis shift, cash units.
    credit: i128,
    /// The same in whole atoms, rounded up (what `adl_taken` records).
    atoms: u64,
    window: i64,
}

/// The winner read and ranked, the order checked, the levy capped at its
/// profit and at its equity above its maintenance margin, and sized against
/// the trader's exact loss.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn plan_levy(
    a: &LossAdl,
    event: &crate::state::LiquidationEvent,
    row: &PolicyMarket,
    remaining: &[AccountInfo],
    records: usize,
    epoch: u64,
    amount: u64,
    owed_cash: u128,
    now: i64,
    rate: u64,
) -> Result<Levy> {
    let root = a.vega_state.key();
    let pool = a.pool.key();
    let key = a.perp_market.key();
    let winner = a.winner_trader_account.key();
    let (current, _safety) = mark_and_safety(&a.perp_market, &a.oracle, &a.safety_feed, root, row, now)?;
    let index = index_for(&a.funding_market, pool, key, epoch, now, a.perp_market.funding_period_secs)
        .map_err(price_error)?;
    let sequence =
        FundingMarket::try_deserialize(&mut a.funding_market.try_borrow_data()?.as_ref())?.sequence;
    // Another wallet, neither held nor locked (a levy would push a weak
    // account toward its own liquidation); it reads no compliance state or
    // registry record.
    require_other_wallet(&a.winner_trader_account.owner, &a.trader_account.owner)?;
    require!(!a.winner_cash.held_or_locked(now), LiquidationError::AdlIneligible);
    let leg = party_leg(&a.winner_portfolio, &key, current.mark, index)?;
    let layout = whole_layout(&a.config, &a.winner_portfolio, &a.winner_collateral, key)?;
    // The held claim the step writes counts against the same limit.
    let whole_fits = LOSS_ADL_FIXED_KEYS
        .checked_add(layout.len())
        .and_then(|n| n.checked_add(records))
        .ok_or_else(overflow)?
        <= crate::instructions::liquidation::liquidation_fill::MAX_TX_ACCOUNT_LOCKS;
    let health = a.winner_health.to_account_info();
    let rank = if whole_fits {
        require!(
            health.key() == crate::instructions::liquidation::health_snapshot::snapshot_address(&winner),
            LiquidationError::SnapshotMismatch
        );
        let whole = WholeReads {
            root,
            pool_key: pool,
            epoch,
            now,
            settlement_mint: a.vega_state.settlement_mint,
            config: &a.config,
            trader: winner,
            current,
            index,
            rate,
        };
        rank_whole(&whole, &a.winner_portfolio, &a.winner_cash, &a.winner_collateral, &layout, remaining, leg)?
    } else {
        require!(remaining.is_empty(), ClearingError::Dependencies);
        let reads = SnapshotReads {
            config: &a.config,
            pool: &a.pool,
            pool_key: pool,
            policy: &a.policy,
            row,
            market: key,
            mark: current.mark,
            funding_sequence: sequence,
            now,
            rate,
        };
        rank_by_health_snapshot(&health, &winner, &a.winner_cash, leg, &reads)?
    };
    require!(
        amount <= loss_adl_cap(leg.upnl, rank.equity, rank.mm)?,
        LiquidationError::AdlIneligible
    );
    let window = adl_window(now, row.round_interval_secs)?;
    check_adl_order(
        event.loss_adl_mark(&key, window),
        AdlRank {
            score: rank.score,
            trader_account: winner,
        },
    )?;
    // The credit is the amount, but never more than the trader's USD loss in
    // whole cash units: the trader never ends with positive cash the winner
    // paid for (its sub-unit carry is cleared as dust after the credit), and
    // the winner gives up exactly the credit.
    let per_atom = i128::try_from(crate::math::liquidation::CASH_PER_ATOM).map_err(|_| overflow())?;
    let owed_cash = i128::try_from(owed_cash).map_err(|_| overflow())?;
    let credit = loss_adl_basis_shift(amount)?.min(owed_cash);
    // A short whose funding receivable exceeds its notional could have its
    // basis pushed to 0 or past it by a full levy: that levy is refused
    // (take less).
    let moved = shifted(leg.entry, credit)?;
    require!(
        levy_keeps_basis_side(leg.entry, moved),
        LiquidationError::AdlIneligible
    );
    let atoms = u64::try_from(
        credit
            .checked_add(per_atom - 1)
            .ok_or_else(overflow)?
            .div_euclid(per_atom),
    )
    .map_err(|_| overflow())?;
    Ok(Levy {
        rank,
        old: leg.entry,
        credit,
        atoms,
        window,
    })
}

pub fn loss_adl<'info>(
    ctx: Context<'_, '_, '_, 'info, LossAdl<'info>>,
    epoch: u64,
    amount: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let remaining = ctx.remaining_accounts;
    let a = ctx.accounts;
    let now = Clock::get()?.unix_timestamp;
    let row = check_gates(a, epoch, now)?;
    require_distinct(a, remaining)?;
    let (pool, trader, winner) = (a.pool.key(), a.trader_account.key(), a.winner_trader_account.key());
    let key = a.perp_market.key();
    let event_ai = a.event.to_account_info();
    let mut event = load_event(&event_ai, &trader, &pool, &a.cash)?;
    require!(
        event.stage == LiquidationStage::LossAdl,
        LiquidationError::WrongStage
    );
    // The trader's own open leg in a released market may still cover part
    // of the loss: no winner pays while it is open.
    require!(
        !released_leg_open(&event),
        LiquidationRecoveryError::ReleasedPositionOpen
    );
    // After a release the event's held claim closes the remaining accounts.
    let record_count = held_claim_accounts(&event);
    let split = remaining
        .len()
        .checked_sub(record_count)
        .ok_or_else(|| error!(LiquidationRecoveryError::HeldClaimMismatch))?;
    let (remaining, claim_accounts) = remaining.split_at(split);
    let held_claim = load_held_claim(claim_accounts, &event, &trader, &pool)?;
    // Alarm runs at the (lower) read; Broken waits (`SettlementRateUnavailable`).
    let read = a.rate.read(&a.vega_state.key())?;
    let rate = read.protective()?;
    let mut bound = bind_settlement(
        pool,
        epoch,
        trader,
        &a.portfolio,
        &a.compartment,
        &a.settlement,
        &a.settlement_ledger,
    )?;

    // The trader's own queued gain first. When it is all there is to apply
    // (`amount` 0), the step applies it alone, so a loss the gain covers
    // never waits at LossAdl.
    // USD on USD at the step's rate: the netting's own aggregate copy is
    // unused (`set_bucket` moves the pool's aggregates).
    let had_loss = crate::instructions::liquidation::rate_paths::live_cash_exact(&a.cash, rate)? < 0;
    let mut cash: FundingCashState = usd_state(&a.cash, rate)?;
    // The whole cash units owed; a sub-unit carry beside them is cleared
    // as dust after the credits (`clear_settled_carry`), never netted as one
    // more unit that would normalise into a share.
    let owed = cash.cash_numerator.min(0).unsigned_abs();
    let mut unused_aggregate = 0i128;
    let netted = net_own_gain(
        true,
        &mut bound.settlement,
        &mut bound.ledger,
        &mut cash,
        &mut unused_aggregate,
        owed,
    )?;
    write_usd(&mut a.cash, &mut a.pool, cash.cash_numerator, rate)?;
    require!(amount > 0 || netted > 0, LiquidationError::ZeroAmount);
    let loss = unbacked_loss(pending_loss_atoms(&a.cash, rate)?, event.recovered_value);
    require!(amount <= loss, LiquidationError::AdlIneligible);

    let levy = if amount > 0 {
        // Whole cash units the trader owes (its sub-unit carry is cleared as
        // dust after the credit, `clear_settled_carry`).
        let owed_cash = a.cash.bucket().view(rate)?.min(0).unsigned_abs();
        Some(plan_levy(
            a,
            &event,
            &row,
            remaining,
            record_count,
            epoch,
            amount,
            owed_cash,
            now,
            rate,
        )?)
    } else {
        // No winner is read: no account may follow but the held claim.
        require!(remaining.is_empty(), ClearingError::Dependencies);
        None
    };

    // The trader's loss falls by the credit: no tokens move; a credit every
    // snapshot reader adds.
    // USD to the trader's USD loss (the credit is at most the loss, so no
    // share is created; a bucket still holding shares beside the loss is
    // normalised at the rate).
    let credit = levy.as_ref().map_or(0, |l| l.credit);
    apply_usd(&mut a.cash, &mut a.pool, credit, rate)?;
    // The loss cleared in full: its sub-unit carry with it.
    crate::instructions::liquidation::rate_paths::clear_settled_carry(&mut a.cash, &mut a.pool, had_loss)?;
    let quote_credit = netted
        .checked_add(u128::try_from(credit).map_err(|_| overflow())?)
        .ok_or_else(overflow)?;
    a.cash.add_quote_credit(quote_credit)?;
    let carry = bound.carry.as_ref().map(|c| &c.isolated_carry);
    let loss_after = trader_loss(
        a.cash.bucket().view(rate)?,
        a.cash.carry,
        &bound.portfolio,
        carry,
        None,
    )?;
    bound.settlement.reconcile_loss(&mut bound.ledger, loss_after)?;
    store_owned(&a.settlement, &*bound.settlement)?;
    store_owned(&a.settlement_ledger, &*bound.ledger)?;

    // The winner's entry moves toward the mark by exactly the credit.
    let (score, taken) = if let Some(l) = &levy {
        let new = shifted(l.old, l.credit)?;
        let p = &mut a.winner_portfolio.state;
        let slot = p.positions[..usize::from(p.position_count)]
            .iter()
            .position(|x| x.market == key)
            .ok_or_else(|| error!(LiquidationError::AdlIneligible))?;
        p.positions[slot] = new;
        a.book.basis_numerator = a.book.basis_numerator.checked_add(l.credit).ok_or_else(overflow)?;
        follow_open_interest(a, l.old, new)?;
        let index = a.perp_market.market_index;
        a.winner_cash.add_adl_taken(index, l.atoms)?;
        a.winner_cash.bump_health_seq()?;
        a.pool.adl_deferred_backing = a
            .pool
            .adl_deferred_backing
            .checked_add(l.atoms)
            .ok_or_else(overflow)?;
        event.totals.loss_adl_taken = event.totals.loss_adl_taken.checked_add(l.atoms).ok_or_else(overflow)?;
        event.set_loss_adl_mark(
            key,
            AdlRank {
                score: l.rank.score,
                trader_account: winner,
            },
            l.window,
        )?;
        (l.rank.score, a.winner_cash.adl_taken_in(index))
    } else {
        (0, 0)
    };

    // After a release, what ADL covered is owed back to the fund out of
    // the held units, after the lenders.
    let taken_atoms = levy.as_ref().map_or(0, |l| l.atoms);
    let released_adl = event.toward_released_claims(taken_atoms);
    if let Some((claim_ai, mut claim)) = held_claim {
        event.totals.released_adl = event
            .totals
            .released_adl
            .checked_add(released_adl)
            .ok_or_else(overflow)?;
        claim.add_adl(released_adl)?;
        store_held_claim(claim_ai, &claim)?;
    }
    let applied = u64::try_from(netted / atoms_to_cash(1)?).map_err(|_| overflow())?;
    event.totals.own_gain_applied = event.totals.own_gain_applied.checked_add(applied).ok_or_else(overflow)?;
    // The credits enter the snapshot through its counters (USD); its shares
    // are valued at this step's rate from here on.
    event.snapshot.rebase_rate(rate)?;
    event.snapshot.shares_at = a.cash.shares;
    event.last_progress_ts = now;
    store_event(&event_ai, &event)?;
    emit!(LiquidationLossAdl {
        trader_account: trader,
        event_seq: event.event_seq,
        winner,
        perp_market: key,
        amount: levy.as_ref().map_or(0, |l| l.atoms),
        score,
        own_gain_applied: applied,
        pending_loss_after: pending_loss_atoms(&a.cash, rate)?,
        winner_adl_taken: taken,
        released_adl,
        rate,
        rate_state: read.state_code(),
    });
    Ok(())
}

#[cfg(test)]
mod tests;
