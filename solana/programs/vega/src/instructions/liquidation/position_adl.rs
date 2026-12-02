//! `position_adl`: when the order book has failed a liquidated trader's
//! market side for long enough, the liquidation key closes part of the
//! trader's position against an opposing position (the counterparty) at
//! the mark, with no fee. Neither party signs.
//!
//! Due only when the market side's shared rounds failed
//! `rounds_before_position_adl` times in a row, over at least that many
//! round intervals, and the event saw that many of the failures after it
//! joined (`AdlNotDue`). Dust (the event's whole remaining size, below one
//! lot) is never a round's quota and so never builds a streak: it closes
//! without one. Book liquidity is not used: the round's quota and fills are
//! untouched; the event's demand falls by the quantity, as a fill lowers it.
//!
//! The counterparty holds the opposite side of the market as a cross leg at
//! least as large as the quantity, is not the trader's wallet (any of its
//! sub-accounts), has unrealized profit and equity above 0
//! (`AdlIneligible`); it reads no compliance state or registry record
//! (owner decision). An account held before a liquidation or locked in its
//! own event is skipped (`AdlCounterpartyInLiquidation`): forcing a
//! position onto an account in trouble would deepen its own liquidation.
//! Counterparties are taken in ranking order within the market, the event
//! and one ranking window (the round interval): a lower ADL score
//! (`U / equity`) than the last one taken in that window, or an equal score
//! and a higher trader-account key (`AdlOrder`). A new window starts the
//! ranking afresh, so a price move between picks never leaves the rest out
//! of reach, and a party passed over in one window stays eligible in the
//! next. The chain cannot prove the keeper took the top-ranked account, only
//! that within a window it never goes back up the ranking and never takes
//! the same rank twice.
//!
//! The counterparty is read whole when that fits the account limit (its
//! other markets, collateral pairs and line accounts as remaining
//! accounts, `adl_party::rank_whole`), else through its own fresh
//! `HealthSnapshot`.
//!
//! Checks, all before anything is written: the liquidation key, the global
//! pause (the soft pause does not stop it), the policy, its `position_adl`
//! bit and market row; the trader's event open and at Reduce; the market
//! not halted, the session open; fresh and agreeing mark and safety prices;
//! the event's snapshot fresh, its leg's funding interval unchanged and both
//! prices within the band of its anchors, the target not reached; the
//! quantity above 0 (`ZeroAmount`), at most the event's remaining size
//! clamped to the live position (`ExceedsRemaining`) and whole lots unless
//! it is that whole remaining size (`OffLotSize`); the round canonical and
//! ADL due (dust excepted); the counterparty eligible and in order; every
//! account distinct (`Dependencies`).
//!
//! Account limit: `POSITION_ADL_FIXED_KEYS` (29) plus the counterparty's
//! whole read when it fits 64, else none (its snapshot is a named account).
//!
//! Settlement rate: the `rate` accounts (`settlement_rate`, the staking
//! vault, the sUSDaf mint) come after the fixed accounts. The step runs at
//! the protective reading: the guarded rate when Valid, the (lower) read in
//! Alarm; while Broken it refuses with `SettlementRateUnavailable` (8000)
//! and writes nothing. A refused rate account is `RateSourceInvalid` (9220),
//! an absent one 8000.
use crate::constants::{
    FUNDING_BOOK_SEED, FUNDING_CASH_SEED, FUNDING_COLLATERAL_SEED, CASH_POOL_SEED, FUNDING_PORTFOLIO_SEED,
    LIQUIDATION_POLICY_SEED, PERP_MARKET_SEED, PROTOCOL_CONFIG_SEED, TRADER_SEED,
    VAULT_LEDGER_SEED, VEGA_STATE_SEED,
};
use crate::{
    clearing_core::{position, ClearingError, TrustedMarket},
    errors::{LiquidationError, MarketRulesError, VegaError},
    events::LiquidationPositionAdl,
    instructions::collateral::collateral_value::FillCollateral,
    instructions::liquidation::adl_party::{
        adl_window, party_leg, rank_by_health_snapshot, rank_whole, require_other_wallet,
        whole_layout, PartyRank, SnapshotReads, WholeReads,
    },
    instructions::liquidation::begin_liquidation::within_band,
    instructions::liquidation::event_steps::{fresh_equity, load_event, store_event},
    instructions::liquidation::health_snapshot::price_error,
    // The `__client_accounts_*` / `__cpi_client_accounts_*` modules Anchor
    // generates for the nested `rate` group must be in scope here.
    instructions::settlement::rate_accounts::{
        SettlementRateAccounts, SettlementRateAccountsBumps, RATE_ALARM,
        __client_accounts_settlement_rate_accounts, __cpi_client_accounts_settlement_rate_accounts,
    },
    instructions::liquidation::liquidation_fill::{
        loss_atoms, mark_and_safety, no_collateral, require_party,
    },
    instructions::settlement::auth::order::{MARGIN_CROSS, SIDE_BUY, SIDE_SELL},
    instructions::settlement::clearing_funding_fees::FeeRole,
    instructions::settlement::clearing_funding_fill::{
        emit_settlement, execute_funded_kernel, require_fill_bindings, ExecutionFields,
        ExecutionMode, FillBindings, FundedPairAccounts,
    },
    instructions::settlement::funded_health::index_for,
    instructions::settlement::settlement_phases::PhaseState,
    math::liquidation::{
        check_adl_order, failed_seen, liquidation_target, position_adl_due,
        AdlRank, Session, SideStreak,
    },
    math::ssort::SSort as _,
    state::{
        config::{ProtocolConfig, PROTOCOL_CONFIG_VERSION},
        funding::{FundingBook, FundingCash, CashPool, FundingPortfolio},
        liquidation_round_address,
        market_rules::{read_rules, MarketStatus},
        with_round, FundingCollateral, FundingMarket, FundingSettlement, FundingSettlementLedger, LiquidationEvent,
        LiquidationPolicy, LiquidationStage, PerpMarket, PolicyMarket, TraderAccount,
        VaultLedger, VegaState, COVER_NONE, NO_DEMAND_SLOT, PAUSE_POSITION_ADL,
    },
};
use anchor_lang::prelude::*;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct PositionAdl<'info> {
    /// Writable: the close moves open interest.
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
    /// CHECK: the policy row's safety feed, bound in the handler.
    pub safety_feed: UncheckedAccount<'info>,
    /// CHECK: the market's `FundingMarket` in this pool, bound by `index_for`.
    pub funding_market: UncheckedAccount<'info>,
    #[account(
        seeds = [VAULT_LEDGER_SEED, vega_state.settlement_mint.as_ref()],
        bump = vault_ledger.bump,
    )]
    pub vault_ledger: Box<Account<'info, VaultLedger>>,
    /// CHECK: the market's `LiquidationMarketRound`, bound in the handler.
    #[account(mut)]
    pub round: UncheckedAccount<'info>,
    /// CHECK: the trader's open event, loaded and bound to its lock in the
    /// handler (`EventMismatch` otherwise).
    #[account(mut)]
    pub event: UncheckedAccount<'info>,
    #[account(
        seeds = [TRADER_SEED, victim_trader_account.owner.as_ref(), &victim_trader_account.account_index.to_le_bytes()],
        bump = victim_trader_account.bump,
    )]
    pub victim_trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), victim_trader_account.key().as_ref()],
        bump = victim_cash.bump,
    )]
    pub victim_cash: Box<Account<'info, FundingCash>>,
    #[account(
        mut,
        seeds = [FUNDING_PORTFOLIO_SEED, pool.key().as_ref(), victim_trader_account.key().as_ref()],
        bump = victim_portfolio.state.bump,
    )]
    pub victim_portfolio: Box<Account<'info, FundingPortfolio>>,
    /// Canonical address and binding checked by `require_bound`.
    #[account(mut)]
    pub victim_settlement: Box<Account<'info, FundingSettlement>>,
    /// Canonical address and binding checked by `require_bound`.
    #[account(mut)]
    pub settlement_ledger: Box<Account<'info, FundingSettlementLedger>>,
    #[account(
        seeds = [TRADER_SEED, counterparty_trader_account.owner.as_ref(), &counterparty_trader_account.account_index.to_le_bytes()],
        bump = counterparty_trader_account.bump,
    )]
    pub counterparty_trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), counterparty_trader_account.key().as_ref()],
        bump = counterparty_cash.bump,
    )]
    pub counterparty_cash: Box<Account<'info, FundingCash>>,
    #[account(
        mut,
        seeds = [FUNDING_PORTFOLIO_SEED, pool.key().as_ref(), counterparty_trader_account.key().as_ref()],
        bump = counterparty_portfolio.state.bump,
    )]
    pub counterparty_portfolio: Box<Account<'info, FundingPortfolio>>,
    /// Canonical address and binding checked by `require_bound`.
    #[account(mut)]
    pub counterparty_settlement: Box<Account<'info, FundingSettlement>>,
    #[account(
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), counterparty_trader_account.key().as_ref()],
        bump = counterparty_collateral.bump,
    )]
    pub counterparty_collateral: Box<Account<'info, FundingCollateral>>,
    /// CHECK: the counterparty's `HealthSnapshot`, bound by `adl_party`
    /// (read only when the counterparty is not read whole). Never written:
    /// it stays writable only so the account list keeps its interface.
    #[account(mut)]
    pub counterparty_health: UncheckedAccount<'info>,
    /// The liquidation key.
    pub signer: Signer<'info>,
    /// The settlement rate the step reads both parties' cash at.
    pub rate: SettlementRateAccounts<'info>,
}

/// What the checks established for the close and the writes.
struct Plan {
    event: Box<LiquidationEvent>,
    current: TrustedMarket,
    funding_index: i128,
    /// The event's entry for the market and its remaining size before the
    /// close, clamped to the live position.
    entry: usize,
    remaining: u64,
    /// The trader closes a long (the counterparty buys).
    victim_long: bool,
    rank: PartyRank,
    /// The ranking window of this pick.
    window: i64,
}

/// The gates every liquidation step shares, then this step's own.
#[inline(never)]
fn check_gates(a: &PositionAdl, epoch: u64) -> Result<PolicyMarket> {
    let root = a.vega_state.key();
    let pool = a.pool.key();
    a.pool.require_binding(epoch, &root)?;
    require!(
        a.config.version == PROTOCOL_CONFIG_VERSION && a.policy.pool == pool,
        ClearingError::Binding
    );
    require!(
        a.config.is_liquidation_signer(&a.signer.key()),
        LiquidationError::NotLiquidationKey
    );
    // Only the global pause stops a liquidation stage; the soft pause does not.
    require!(!a.vega_state.global_pause, VegaError::Paused);
    require!(a.policy.enabled, LiquidationError::PolicyDisabled);
    require!(
        a.policy.pause_bits & PAUSE_POSITION_ADL == 0,
        LiquidationError::StagePaused
    );
    a.policy
        .row(&a.perp_market.key())
        .copied()
        .ok_or_else(|| error!(LiquidationError::MarketNotInPolicy))
}

/// The pool, book and ledger, and both parties' accounts, as a fill checks
/// them.
#[inline(never)]
fn require_pool(a: &PositionAdl, epoch: u64) -> Result<()> {
    let pool = a.pool.key();
    require_fill_bindings(&FillBindings {
        root: a.vega_state.key(),
        epoch,
        settlement_mint: a.vega_state.settlement_mint,
        pool_key: pool,
        pool: &a.pool,
        vault_ledger_key: a.vault_ledger.key(),
        vault_ledger: &a.vault_ledger,
        book: &a.book,
        market_key: a.perp_market.key(),
        market: &a.perp_market,
    })?;
    let (victim, counterparty) = (a.victim_trader_account.key(), a.counterparty_trader_account.key());
    require_party(&a.victim_cash, &a.victim_portfolio, &pool, epoch, &victim)?;
    require_party(
        &a.counterparty_cash,
        &a.counterparty_portfolio,
        &pool,
        epoch,
        &counterparty,
    )?;
    let pool_epoch = a.pool.epoch;
    a.victim_settlement
        .require_bound(a.victim_settlement.key(), pool, pool_epoch, victim)?;
    a.counterparty_settlement.require_bound(
        a.counterparty_settlement.key(),
        pool,
        pool_epoch,
        counterparty,
    )?;
    a.settlement_ledger
        .require_bound(a.settlement_ledger.key(), pool, pool_epoch)
}

/// Every account is distinct (`Dependencies`): the counterparty is never
/// the trader, and no account stands in for another.
#[inline(never)]
fn require_distinct(a: &PositionAdl, remaining: &[AccountInfo]) -> Result<()> {
    let mut keys: Vec<Pubkey> = a.to_account_infos().iter().map(|x| x.key()).collect();
    keys.extend(remaining.iter().map(|x| x.key()));
    keys.ssort();
    require!(
        keys.windows(2).all(|w| w[0] != w[1]),
        ClearingError::Dependencies
    );
    Ok(())
}

/// Position ADL is due on the event's side of the market: the round's
/// failure streak and its time floor, and the failures the event saw.
fn require_due(round: &AccountInfo, row: &PolicyMarket, side: u8, joined_round_seq: u64, now: i64) -> Result<()> {
    let (round_seq, streak) = with_round(round, |r| {
        let s = r
            .sides
            .get(usize::from(side))
            .ok_or_else(|| error!(LiquidationError::RoundAccountMismatch))?;
        Ok((
            r.round_seq(),
            SideStreak {
                fail_streak: s.fail_streak(),
                streak_start_seq: s.streak_start_seq(),
                streak_start_ts: s.streak_start_ts(),
            },
        ))
    })?;
    let seen = failed_seen(round_seq, streak, joined_round_seq)?;
    require!(
        position_adl_due(
            streak,
            seen,
            row.rounds_before_position_adl,
            row.round_interval_secs,
            now
        )?,
        LiquidationError::AdlNotDue
    );
    Ok(())
}

/// Every check of the close, before anything is written.
#[inline(never)]
fn plan_close(
    a: &PositionAdl,
    epoch: u64,
    quantity: u64,
    remaining_accounts: &[AccountInfo],
    now: i64,
    rate: u64,
) -> Result<Box<Plan>> {
    let row = check_gates(a, epoch)?;
    let pool = a.pool.key();
    let key = a.perp_market.key();
    let victim = a.victim_trader_account.key();
    let event = load_event(&a.event.to_account_info(), &victim, &pool, &a.victim_cash)?;
    require!(
        event.stage == LiquidationStage::Reduce,
        LiquidationError::WrongStage
    );
    let p = &a.policy;
    let rules = read_rules(&a.perp_market.to_account_info().try_borrow_data()?)?;
    require!(
        rules.status != MarketStatus::Halted,
        MarketRulesError::MarketHalted
    );
    let reopened = rules
        .status_changed_ts
        .checked_add(i64::from(p.reopen_delay_secs))
        .ok_or_else(overflow)?;
    require!(
        now >= reopened
            && row.session(p, now)? == Session::Open,
        LiquidationError::SessionClosed
    );
    let (current, safety) = mark_and_safety(
        &a.perp_market,
        &a.oracle,
        &a.safety_feed,
        a.vega_state.key(),
        &row,
        now,
    )?;
    let funding_index = index_for(
        &a.funding_market,
        pool,
        key,
        epoch,
        now,
        a.perp_market.funding_period_secs,
    )
    .map_err(price_error)?;
    let sequence =
        FundingMarket::try_deserialize(&mut a.funding_market.try_borrow_data()?.as_ref())?.sequence;

    // The trader's snapshot: fresh, this market's leg unchanged and in band,
    // and the target not reached (ADL closes only what liquidation needs).
    let equity = fresh_equity(&event, &a.config, &a.pool, p, &a.victim_cash, now, rate)?;
    let leg = *event
        .snapshot
        .markets
        .iter()
        .find(|m| m.market == key)
        .ok_or_else(|| error!(LiquidationError::SnapshotMismatch))?;
    require!(
        sequence == leg.funding_sequence,
        LiquidationError::SnapshotSettingsChanged
    );
    require!(
        within_band(current.mark, leg.anchor_mark, row.snapshot_price_band_bps)
            && within_band(safety, leg.anchor_safety, row.snapshot_price_band_bps),
        LiquidationError::SnapshotPriceMoved
    );
    let target = liquidation_target(event.snapshot.mm, event.snapshot.im, p.target_health_bps)?;
    require!(
        equity < 0 || equity.unsigned_abs() < target,
        LiquidationError::TargetReached
    );

    // The trader's leg: cross, as the snapshot lists it.
    let ps = &a.victim_portfolio.state;
    let live = position(ps, key);
    let slot = ps.positions[..usize::from(ps.position_count)]
        .iter()
        .position(|x| x.market == key)
        .ok_or_else(|| error!(LiquidationError::ExceedsRemaining))?;
    require!(
        leg.cross && ps.position_margin_modes[slot] == MARGIN_CROSS,
        LiquidationError::SnapshotMismatch
    );
    require!(
        live.quantity != 0 && live.quantity.signum() == leg.quantity.signum(),
        LiquidationError::SnapshotMismatch
    );
    require!(quantity > 0, LiquidationError::ZeroAmount);
    let entry = event
        .markets
        .iter()
        .position(|m| m.market == key && m.demand_counted)
        .ok_or_else(|| error!(LiquidationError::ExceedsRemaining))?;
    let e = event.markets[entry];
    let live_size = u64::try_from(live.quantity.unsigned_abs()).map_err(|_| overflow())?;
    let remaining = e.remaining.min(live_size);
    require!(quantity <= remaining, LiquidationError::ExceedsRemaining);
    // Whole lots, except the dust that ends the event's remaining size.
    let lot = a.perp_market.min_order_size;
    require!(lot > 0, MarketRulesError::InvalidMarketRules);
    require!(
        quantity == remaining || quantity % lot == 0,
        MarketRulesError::OffLotSize
    );

    // The round and the streak.
    let (round_key, _) = liquidation_round_address(&pool, &key);
    require!(
        a.round.key() == round_key,
        LiquidationError::RoundAccountMismatch
    );
    {
        let round_ai = a.round.to_account_info();
        with_round(&round_ai, |r| {
            require!(
                r.pool == pool && r.perp_market == key,
                LiquidationError::RoundAccountMismatch
            );
            Ok(())
        })?;
        // Dust below one lot can never be a round's quota, so it never
        // builds a failure streak: it closes at the mark without one.
        let dust = quantity == remaining && remaining < lot;
        if !dust {
            require_due(&round_ai, &row, e.side, e.joined_round_seq, now)?;
        }
    }

    // The counterparty: another wallet, not in liquidation trouble of its
    // own, the opposite side and at least the quantity, with profit and
    // equity, in ranking order. It reads no compliance state or registry
    // record.
    require_other_wallet(&a.counterparty_trader_account.owner, &a.victim_trader_account.owner)?;
    require!(
        !a.counterparty_cash.held_or_locked(now),
        LiquidationError::AdlCounterpartyInLiquidation
    );
    let victim_long = live.quantity > 0;
    let cp = party_leg(&a.counterparty_portfolio, &key, current.mark, funding_index)?;
    require!(
        (cp.entry.quantity > 0) != victim_long
            && cp.entry.quantity.unsigned_abs() >= u128::from(quantity),
        LiquidationError::AdlIneligible
    );
    let reads = SnapshotReads {
        config: &a.config,
        pool: &a.pool,
        pool_key: a.pool.key(),
        policy: p,
        row: &row,
        market: key,
        mark: current.mark,
        funding_sequence: sequence,
        now,
        rate,
    };
    let counterparty = a.counterparty_trader_account.key();
    let health = a.counterparty_health.to_account_info();
    let layout = whole_layout(&a.config, &a.counterparty_portfolio, &a.counterparty_collateral, key)?;
    let whole_fits = POSITION_ADL_FIXED_KEYS
        .checked_add(layout.len())
        .ok_or_else(overflow)?
        <= crate::instructions::liquidation::liquidation_fill::MAX_TX_ACCOUNT_LOCKS;
    let rank = if whole_fits {
        // Read whole when it fits: no snapshot an account's own activity can
        // void keeps it out of the ranking.
        require!(
            health.key() == crate::instructions::liquidation::health_snapshot::snapshot_address(&counterparty),
            LiquidationError::SnapshotMismatch
        );
        let whole = WholeReads {
            root: a.vega_state.key(),
            pool_key: pool,
            epoch,
            now,
            settlement_mint: a.vega_state.settlement_mint,
            config: &a.config,
            trader: counterparty,
            current,
            index: funding_index,
            rate,
        };
        rank_whole(
            &whole,
            &a.counterparty_portfolio,
            &a.counterparty_cash,
            &a.counterparty_collateral,
            &layout,
            remaining_accounts,
            cp,
        )?
    } else {
        require!(remaining_accounts.is_empty(), ClearingError::Dependencies);
        rank_by_health_snapshot(&health, &counterparty, &a.counterparty_cash, cp, &reads)?
    };
    // The order holds within one ranking window; a new window starts afresh.
    let window = adl_window(now, row.round_interval_secs)?;
    let last = (e.last_adl_key != Pubkey::default() && e.last_adl_window == window).then_some(AdlRank {
        score: e.last_adl_score,
        trader_account: e.last_adl_key,
    });
    check_adl_order(
        last,
        AdlRank {
            score: rank.score,
            trader_account: counterparty,
        },
    )?;
    Ok(Box::new(Plan {
        event,
        current,
        funding_index,
        entry,
        remaining,
        victim_long,
        rank,
        window,
    }))
}

/// The close's settlement phases at the close's rate, with no collateral
/// read on either side: neither party's health is judged here (both on
/// their snapshots).
fn new_phases(a: &PositionAdl, now: i64, rate: u64, hold_gains: bool) -> Result<Box<PhaseState>> {
    let none = no_collateral();
    let mut phases = PhaseState::boxed(
        &a.counterparty_settlement,
        &a.victim_settlement,
        &a.settlement_ledger,
        a.vault_ledger.total_deposited,
        a.vega_state.total_fees_collected,
        rate,
    );
    // In Alarm the close pays no queued gain (held for a Valid reading).
    phases.hold_gains = hold_gains;
    phases.collateral = FillCollateral::new(
        a.config.collateral_margin,
        a.config.collateral_recognition,
        &none,
        &none,
    );
    phases.collateral.load(
        a.vega_state.key(),
        a.vega_state.settlement_mint,
        [a.counterparty_trader_account.key(), a.victim_trader_account.key()],
        &[],
        now,
    )?;
    Ok(phases)
}

/// Exact cross cash of a cash account, its shares valued at `rate`.
fn exact_cash(c: &FundingCash, rate: u64) -> Result<i128> {
    crate::instructions::liquidation::rate_paths::live_cash_exact(c, rate)
}

/// The event and the round after the close: the snapshot delta, the
/// realized loss, the demand (the round's quota and fills untouched), the
/// order mark. Returns the emitted record.
#[inline(never)]
fn record_close(
    a: &PositionAdl,
    plan: &mut Plan,
    quantity: u64,
    cash_before: i128,
    now: i64,
    slot: u64,
    rate: u64,
) -> Result<LiquidationPositionAdl> {
    let key = a.perp_market.key();
    let pool = a.pool.key();
    let x = position(&a.victim_portfolio.state, key);
    let cash_delta = exact_cash(&a.victim_cash, rate)?
        .checked_sub(cash_before)
        .ok_or_else(overflow)?;
    let event = &mut plan.event;
    // The delta was measured at the close's rate: the snapshot is rebased
    // at it first, then values the shares left.
    event.snapshot.rebase_rate(rate)?;
    event
        .snapshot
        .apply_reduction(&key, x.quantity, x.basis_numerator, cash_delta, 0)?;
    event.snapshot.shares_at = a.victim_cash.shares;
    event.cover_outcome = COVER_NONE;
    event.repaid_since_fill = false;
    event.totals.losses_realized = event
        .totals
        .losses_realized
        .checked_add(loss_atoms(cash_delta)?)
        .ok_or_else(overflow)?;
    let p = &a.policy;
    let equity = fresh_equity(event, &a.config, &a.pool, p, &a.victim_cash, now, rate)?;
    let target = liquidation_target(event.snapshot.mm, event.snapshot.im, p.target_health_bps)?;
    let at_target = equity >= 0 && equity.unsigned_abs() >= target;

    let event_seq = event.event_seq;
    let counterparty = a.counterparty_trader_account.key();
    let e = &mut event.markets[plan.entry];
    let next = plan.remaining.checked_sub(quantity).ok_or_else(overflow)?;
    let leave = next == 0 || at_target;
    let before = e.remaining;
    let lot = a.perp_market.min_order_size;
    with_round(&a.round, |round| {
        require!(
            round.pool == pool && round.perp_market == key,
            LiquidationError::RoundAccountMismatch
        );
        let s = usize::from(e.side);
        let side = round.sides.get_mut(s).ok_or_else(overflow)?;
        if leave {
            side.remove(e.demand_slot, event_seq, before)?;
        } else {
            side.lower(e.demand_slot, event_seq, before - next)?;
        }
        round.follow_demand(s, lot, now)
    })?;
    e.remaining = next;
    e.closed_by_adl = true;
    e.last_adl_score = plan.rank.score;
    e.last_adl_key = counterparty;
    e.last_adl_window = plan.window;
    if leave {
        e.demand_counted = false;
        e.demand_slot = NO_DEMAND_SLOT;
    }
    event.last_fill_slot = slot;
    event.last_progress_ts = now;
    Ok(LiquidationPositionAdl {
        trader_account: a.victim_trader_account.key(),
        event_seq,
        perp_market: key,
        counterparty,
        quantity,
        mark: plan.current.mark,
        score: plan.rank.score,
        cash_delta,
        remaining: next,
        demand_left: leave,
    })
}

/// Accounts every position-ADL transaction locks besides the counterparty's
/// whole read: the 27 named accounts (the three settlement-rate accounts
/// included), Vega's program and the compute budget program (the
/// liquidation key pays the fee).
pub(crate) const POSITION_ADL_FIXED_KEYS: usize = 29;

pub fn position_adl<'info>(
    ctx: Context<'_, '_, '_, 'info, PositionAdl<'info>>,
    epoch: u64,
    quantity: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    let clock = Clock::get()?;
    let now = clock.unix_timestamp;
    require_pool(a, epoch)?;
    let remaining = ctx.remaining_accounts;
    require_distinct(a, remaining)?;
    // Alarm runs at the (lower) read; Broken waits (`SettlementRateUnavailable`).
    let read = a.rate.read(&a.vega_state.key())?;
    let rate = read.protective()?;
    let mut plan = plan_close(a, epoch, quantity, remaining, now, rate)?;
    let mut phases = new_phases(a, now, rate, read.state_code() == RATE_ALARM)?;
    let victim_before = exact_cash(&a.victim_cash, rate)?;
    let mark = plan.current.mark;
    let fields = ExecutionFields {
        size: quantity,
        price: mark,
        peer_price: mark,
        maker_fee_role: FeeRole::Maker,
        // The counterparty takes the trader's side of the close.
        maker_side: if plan.victim_long { SIDE_BUY } else { SIDE_SELL },
        maker_mode: MARGIN_CROSS,
        peer_mode: MARGIN_CROSS,
        maker_im_bps: a.perp_market.initial_margin_bps,
        peer_im_bps: a.perp_market.initial_margin_bps,
    };
    {
        let mut pair = FundedPairAccounts {
            vega_state: &mut a.vega_state,
            perp_market: &mut a.perp_market,
            maker_cash: &mut a.counterparty_cash,
            maker_portfolio: &mut a.counterparty_portfolio,
            taker_cash: &mut a.victim_cash,
            taker_portfolio: &mut a.victim_portfolio,
            pool: &mut a.pool,
            book: &mut a.book,
            vault_ledger: &a.vault_ledger,
        };
        execute_funded_kernel(
            &mut pair,
            fields,
            &[],
            0,
            false,
            plan.current,
            &[plan.current],
            &[(plan.current.key, plan.funding_index)],
            plan.funding_index,
            None,
            None,
            ExecutionMode::PositionAdl(&mut phases),
        )?;
    }
    let record = record_close(a, &mut plan, quantity, victim_before, now, clock.slot, rate)?;
    store_event(&a.event.to_account_info(), &plan.event)?;

    **a.counterparty_settlement = phases.maker.clone();
    **a.victim_settlement = phases.taker.clone();
    **a.settlement_ledger = phases.ledger.clone();
    // The phases at the close's rate, as a bound fill reports them.
    emit_settlement(
        a.pool.key(),
        a.perp_market.key(),
        a.counterparty_trader_account.key(),
        a.victim_trader_account.key(),
        &phases,
    )?;
    emit!(record);
    Ok(())
}

