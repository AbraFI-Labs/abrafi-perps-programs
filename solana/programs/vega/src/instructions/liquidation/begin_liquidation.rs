//! `begin_liquidation`: opens the liquidation event of one trader account
//! from the liquidation key's fresh health snapshot.
//!
//! Begin never reads the positions or the collateral again (that would not
//! fit the account-lock limit); it reads the snapshot, adds what happened
//! since part 2 (credits, the forced-purchase debit, interest at the maximum
//! rate), and re-reads every held market's status, mark and safety price so a
//! dip that has passed cannot start a liquidation; a market that cannot act
//! now (halted, reopening or closed for the weekend) does not stop it while
//! another cross leg can (`SessionClosed` only when none can). It then opens the event,
//! locks the account, budgets insurance and registers the event's demand on
//! each market's shared round.
//!
//! A larger credit line is not tried here: with collateral recognition off
//! a draw adds the same amount to cash and to debt, so it cannot restore
//! health. Begin refuses under any other recognition mode
//! (`LineDrawUnavailable`) until it makes that draw itself, so lifting the
//! recognition setting can never skip the larger line silently.
//!
//! Begin uses its snapshot up: it advances the account's `health_seq`, so the
//! same snapshot can never open a second event.
//!
//! Settlement rate: the `rate` accounts (`settlement_rate`, the staking
//! vault, the sUSDaf mint) come after the fixed accounts. The step runs at
//! the protective reading: the guarded rate when Valid, the (lower) read in
//! Alarm; while Broken it refuses with `SettlementRateUnavailable` (8000)
//! and writes nothing. A refused rate account is `RateSourceInvalid` (9220),
//! an absent one 8000.
use crate::constants::{
    FUNDING_CASH_SEED, CASH_POOL_SEED, HEALTH_SNAPSHOT_SEED, INSURANCE_FUND_SEED,
    LIQUIDATION_EVENT_SEED, LIQUIDATION_POLICY_SEED, PROTOCOL_CONFIG_SEED, VEGA_STATE_SEED,
};
use crate::{
    clearing_core::{trusted_funded_market, ClearingError},
    errors::{LiquidationError, VegaError},
    events::LiquidationBegun,
    instructions::copy::follower::create_pda,
    instructions::debt::debt_margin::atoms_to_cash,
    instructions::liquidation::configure_liquidation_policy::{check_round, round_address},
    instructions::liquidation::health_snapshot::{price_error, require_cash},
    // The `__client_accounts_*` / `__cpi_client_accounts_*` modules Anchor
    // generates for the nested `rate` group must be in scope here.
    instructions::settlement::rate_accounts::{
        SettlementRateAccounts, SettlementRateAccountsBumps,
        __client_accounts_settlement_rate_accounts, __cpi_client_accounts_settlement_rate_accounts,
    },
    math::health_snapshot::{adjusted_equity, divergence_ok, interest_bound, SnapshotCounters},
    math::liquidation::{
        event_budget, liquidation_target, Session, CARRIED_BUDGET_NONE,
    },
    state::{
        config::{ProtocolConfig, COLLATERAL_RECOGNITION_OFF, PROTOCOL_CONFIG_VERSION},
        funding::{FundingCash, CashPool},
        market_rules::{read_rules, MarketStatus},
        EventMarket, EventTotals, HealthSnapshot, InsuranceFund, LiquidationEvent,
        with_round, LiquidationPolicy, LiquidationStage, LiquidationTrigger,
        PerpMarket, SnapshotData, TraderAccount, VegaState, HEALTH_SNAPSHOT_VERSION,
        LIQUIDATION_EVENT_VERSION, PAUSE_REDUCE, SNAPSHOT_COMPLETE,
    },
};
use anchor_lang::prelude::*;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

/// Accounts per held market after the fixed ones: `PerpMarket`, mark feed,
/// safety feed, the market's `LiquidationMarketRound` (writable).
pub const BEGIN_MARKET_ACCOUNTS: usize = 4;

/// Seconds in a UTC hour: funding settles on hour boundaries, so a snapshot
/// expires at the next one.
const SECONDS_PER_HOUR: i64 = 3_600;

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct BeginLiquidation<'info> {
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
    /// Writable: it numbers the pool's events.
    #[account(
        mut,
        seeds = [LIQUIDATION_POLICY_SEED, vega_state.key().as_ref(), pool.key().as_ref()],
        bump = policy.bump,
    )]
    pub policy: Box<Account<'info, LiquidationPolicy>>,
    /// Writable: the event's budget is added to its open budgets.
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
    /// CHECK: the trader's `HealthSnapshot`; loaded in the handler so a
    /// missing one is `SnapshotIncomplete`.
    #[account(
        seeds = [HEALTH_SNAPSHOT_SEED, trader_account.key().as_ref()],
        bump,
    )]
    pub snapshot: UncheckedAccount<'info>,
    /// CHECK: the new event, created in the handler so an open one is
    /// `EventOpen`.
    #[account(
        mut,
        seeds = [LIQUIDATION_EVENT_SEED, trader_account.key().as_ref()],
        bump,
    )]
    pub event: UncheckedAccount<'info>,
    /// The liquidation key.
    pub signer: Signer<'info>,
    /// Pays the event's rent; it is returned when the event closes.
    #[account(mut)]
    pub payer: Signer<'info>,
    pub system_program: Program<'info, System>,
    /// The settlement rate the begin values the trader's shares at.
    pub rate: SettlementRateAccounts<'info>,
}

/// The trader's complete, usable snapshot written by the liquidation key.
fn load_key_snapshot(a: &BeginLiquidation, now: i64, slot: u64) -> Result<Box<HealthSnapshot>> {
    let ai = &a.snapshot;
    require!(
        *ai.owner == crate::ID && !ai.data_is_empty(),
        LiquidationError::SnapshotIncomplete
    );
    let s = Box::new(HealthSnapshot::try_deserialize(
        &mut ai.try_borrow_data()?.as_ref(),
    )?);
    require!(
        s.version == HEALTH_SNAPSHOT_VERSION
            && s.trader_account == a.trader_account.key()
            && s.pool == a.pool.key(),
        LiquidationError::SnapshotMismatch
    );
    let d = &s.data;
    require!(
        d.parts_done == SNAPSHOT_COMPLETE,
        LiquidationError::SnapshotIncomplete
    );
    // Only the liquidation key's snapshot starts a liquidation.
    require!(
        a.config.is_liquidation_signer(&d.writer),
        LiquidationError::SnapshotMismatch
    );
    require!(
        a.config.risk_epoch == d.risk_epoch_at
            && a.pool.funding_publications == d.funding_publications_at,
        LiquidationError::SnapshotSettingsChanged
    );
    let age = now.checked_sub(d.part1_ts).ok_or_else(overflow)?;
    let same_hour = d.part1_ts.div_euclid(SECONDS_PER_HOUR) == now.div_euclid(SECONDS_PER_HOUR);
    require!(
        a.cash.health_seq == d.health_seq_at
            && age >= 0
            && age <= i64::from(a.policy.snapshot_max_age_secs)
            && same_hour,
        LiquidationError::SnapshotExpired
    );
    let since_part2 = slot.checked_sub(d.part2_slot).ok_or_else(overflow)?;
    require!(
        since_part2 <= u64::from(a.policy.begin_part2_max_slots),
        LiquidationError::SnapshotPart2TooOld
    );
    Ok(s)
}

/// Whether a held market can be liquidated now: not halted, past the reopen
/// delay after its last status change, and in its weekly session (where the
/// window applies to its row). Begin and the pre-liquidation hold read a
/// leg the same way, so a hold is set only when a begin could follow.
pub(crate) fn leg_can_act(
    policy: &LiquidationPolicy,
    row: &crate::state::PolicyMarket,
    rules: &crate::state::market_rules::MarketRules,
    now: i64,
) -> Result<bool> {
    let reopened = rules
        .status_changed_ts
        .checked_add(i64::from(policy.reopen_delay_secs))
        .ok_or_else(overflow)?;
    Ok(rules.status != MarketStatus::Halted
        && now >= reopened
        && row.session(policy, now)? == Session::Open)
}

/// Whether `price` is within `band_bps` of `anchor`: `|price − anchor| ×
/// 10,000 ≤ band × anchor` (exactly at the band passes).
pub(crate) fn within_band(price: u64, anchor: u64, band_bps: u16) -> bool {
    let diff = u128::from(price.abs_diff(anchor)) * 10_000;
    diff <= u128::from(band_bps) * u128::from(anchor)
}

/// Re-reads one held market: its row, mark and safety (fresh, agreeing,
/// within the band of the snapshot's anchors) and its round account, and
/// returns whether the market can be liquidated now: not halted, past the
/// reopen delay after its last status change, and in its weekly session
/// (where the window applies to it). A market that cannot act now does not
/// stop the event: its leg waits (its rounds, fills and ADL check its own
/// session), so one closed market never shields the account's open ones.
#[inline(never)]
fn check_market(
    a: &BeginLiquidation,
    quad: &[AccountInfo],
    snap: &crate::state::SnapshotMarket,
    now: i64,
) -> Result<bool> {
    let root = a.vega_state.key();
    let pool = a.pool.key();
    for ai in &quad[..3] {
        require!(
            !ai.is_writable && !ai.is_signer && !ai.executable,
            LiquidationError::SnapshotMismatch
        );
    }
    require!(
        quad[0].key() == snap.market && *quad[0].owner == crate::ID,
        LiquidationError::SnapshotMismatch
    );
    let row = a
        .policy
        .row(&snap.market)
        .copied()
        .ok_or_else(|| error!(LiquidationError::MarketNotInPolicy))?;
    let data = quad[0].try_borrow_data()?;
    let m = PerpMarket::try_deserialize(&mut data.as_ref())?;
    let rules = read_rules(&data)?;
    drop(data);
    let active = leg_can_act(&a.policy, &row, &rules, now)?;
    let trusted =
        trusted_funded_market(snap.market, &m, &quad[1], root, now).map_err(price_error)?;
    require!(
        quad[2].key() == row.safety_feed && crate::oracle_feed::is_feed_account(&quad[2]),
        LiquidationError::SnapshotMismatch
    );
    let safety = crate::oracle_feed::read_index(
        &quad[2].try_borrow_data()?,
        now,
        crate::oracle::effective_max_staleness_secs(m.oracle_max_staleness_secs),
        crate::oracle::effective_max_conf_bps(m.oracle_max_conf_bps),
    )
    .map_err(|_| error!(LiquidationError::PriceInvalid))?
    .price;
    require!(
        divergence_ok(trusted.mark, safety, row.safety_divergence_bps),
        LiquidationError::SafetyDivergence
    );
    require!(
        within_band(trusted.mark, snap.anchor_mark, row.snapshot_price_band_bps)
            && within_band(safety, snap.anchor_safety, row.snapshot_price_band_bps),
        LiquidationError::SnapshotPriceMoved
    );
    let (round, _) = round_address(&pool, &snap.market);
    require!(
        quad[3].key() == round && quad[3].is_writable,
        LiquidationError::RoundAccountMismatch
    );
    check_round(&quad[3], &pool, &snap.market)?;
    Ok(active)
}

/// Registers the event's demand in one market on its round, returning the
/// event's entry for that market.
fn register_demand(
    ai: &AccountInfo,
    market: Pubkey,
    quantity: i128,
    event_seq: u64,
) -> Result<EventMarket> {
    let side: u8 = if quantity > 0 { 0 } else { 1 };
    let size = u64::try_from(quantity.unsigned_abs()).map_err(|_| overflow())?;
    let (joined_round_seq, slot) = with_round(ai, |round| {
        let slot = round.sides[usize::from(side)].register(event_seq, size)?;
        Ok((round.round_seq(), slot))
    })?;
    Ok(EventMarket {
        market,
        side,
        start_size: size,
        remaining: size,
        joined_round_seq,
        demand_counted: true,
        demand_slot: slot,
        ..EventMarket::default()
    })
}

pub fn begin_liquidation<'info>(
    ctx: Context<'_, '_, '_, 'info, BeginLiquidation<'info>>,
    epoch: u64,
    trigger: LiquidationTrigger,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let remaining = ctx.remaining_accounts;
    let event_bump = ctx.bumps.event;
    let a = ctx.accounts;
    let root = a.vega_state.key();
    let pool = a.pool.key();
    let trader = a.trader_account.key();
    a.pool.require_binding(epoch, &root)?;
    require!(
        a.config.version == PROTOCOL_CONFIG_VERSION
            && a.policy.pool == pool
            && a.fund.pool == pool,
        ClearingError::Binding
    );
    require_cash(&a.cash, &pool, epoch, &trader)?;
    require!(
        a.config.is_liquidation_signer(&a.signer.key()),
        LiquidationError::NotLiquidationKey
    );
    // Only the global pause stops a liquidation stage; the soft and copy
    // pauses do not.
    require!(!a.vega_state.global_pause, VegaError::Paused);
    require!(a.policy.enabled, LiquidationError::PolicyDisabled);
    require!(
        a.policy.pause_bits & PAUSE_REDUCE == 0,
        LiquidationError::StagePaused
    );
    require!(
        trigger == LiquidationTrigger::Margin,
        LiquidationError::LoanHealthDisabled
    );
    require!(
        a.config.collateral_recognition == COLLATERAL_RECOGNITION_OFF,
        LiquidationError::LineDrawUnavailable
    );
    require!(
        a.cash.liquidation_event_seq == 0,
        LiquidationError::EventOpen
    );
    require!(
        *a.event.owner == anchor_lang::system_program::ID && a.event.data_is_empty(),
        LiquidationError::EventOpen
    );
    let clock = Clock::get()?;
    let now = clock.unix_timestamp;

    let snapshot = load_key_snapshot(a, now, clock.slot)?;
    // Alarm runs at the (lower) read; Broken waits (`SettlementRateUnavailable`).
    let rate = a.rate.read(&root)?.protective()?;
    let d = &snapshot.data;
    let markets = d.markets();
    require!(
        remaining.len() == BEGIN_MARKET_ACCOUNTS * markets.len(),
        LiquidationError::DemandAccountsIncomplete
    );
    let (mut any_cross, mut any_active) = (false, false);
    for (snap, quad) in markets
        .iter()
        .zip(remaining.chunks_exact(BEGIN_MARKET_ACCOUNTS))
    {
        let active = check_market(a, quad, snap, now)?;
        if snap.cross && snap.quantity != 0 {
            any_cross = true;
            any_active |= active;
        }
    }
    // Below maintenance margin the event opens while any cross leg can be
    // liquidated now; it is refused only when every one waits for its market
    // (halted, reopening or closed for the weekend). A flat account has no
    // leg and goes to its sale path.
    require!(!any_cross || any_active, LiquidationError::SessionClosed);

    // Equity now: credits, the debit and the interest bound since part 2.
    let at = SnapshotCounters {
        quote_credit: d.quote_credit_at,
        collateral_credit: d.collateral_credit_at,
        quote_debit: d.quote_debit_at,
    };
    let totals = SnapshotCounters {
        quote_credit: a.cash.quote_credit_total,
        collateral_credit: a.cash.collateral_credit_total,
        quote_debit: a.cash.quote_debit_total,
    };
    let owed = d
        .debt
        .checked_add(atoms_to_cash(d.reserved)?)
        .ok_or_else(overflow)?;
    let elapsed = now.checked_sub(d.accrual_ts).ok_or_else(overflow)?;
    // The shares the snapshot valued at its rate are valued at this one.
    let equity = adjusted_equity(d.equity, at, totals, owed, elapsed)?
        .checked_add(crate::math::health_snapshot::rate_adjustment(
            d.shares_at,
            d.rate_at,
            rate,
        )?)
        .ok_or_else(overflow)?;
    let mm = i128::try_from(d.mm).map_err(|_| overflow())?;
    require!(equity < mm, LiquidationError::VictimHealthy);

    // Only cross positions are in cross equity and are closed by the event.
    let cross: Vec<(usize, &crate::state::SnapshotMarket)> = markets
        .iter()
        .enumerate()
        .filter(|(_, m)| m.cross && m.quantity != 0)
        .collect();
    // A pending loss is negative cash: whole atoms, rounded up.
    let pending_loss =
        crate::instructions::liquidation::rate_paths::pending_loss_atoms(&a.cash, rate)?;
    // A flat account below maintenance owes a loss or a loan its counted
    // collateral does not cover (with collateral not counted for margin, the
    // whole loan): it begins at `flat_begin_stage()` (Sale with the auction
    // built, Reduce without). A secured loan leaves equity at or above 0 and
    // never reaches here.
    let stage = if cross.is_empty() {
        require!(pending_loss > 0 || d.debt > 0, LiquidationError::VictimHealthy);
        flat_begin_stage()
    } else {
        LiquidationStage::Reduce
    };

    let target = liquidation_target(d.mm, d.im, a.policy.target_health_bps)?;
    let budget = event_budget(
        a.fund.balance_tracked,
        a.policy.event_insurance_share_bps,
        a.fund.max_event_share_bps,
        a.cash.carried_budget,
    )?;
    let event_seq = a.policy.next_event_seq;
    a.policy.next_event_seq = event_seq.checked_add(1).ok_or_else(overflow)?;
    a.fund.open_budget_total = a
        .fund
        .open_budget_total
        .checked_add(budget)
        .ok_or_else(overflow)?;

    let mut event_markets = Vec::with_capacity(cross.len());
    for (i, m) in &cross {
        let round = &remaining[i * BEGIN_MARKET_ACCOUNTS + 3];
        event_markets.push(register_demand(round, m.market, m.quantity, event_seq)?);
    }

    // The snapshot is used up; the event's copy is valid at the new
    // sequence and keeps the snapshot as of now: credits and interest folded
    // in, the counters marked at their current values.
    a.cash.bump_health_seq()?;
    let interest = interest_bound(owed, elapsed)?;
    let event_snapshot = SnapshotData {
        health_seq_at: a.cash.health_seq,
        equity,
        quote_credit_at: totals.quote_credit,
        collateral_credit_at: totals.collateral_credit,
        quote_debit_at: totals.quote_debit,
        accrual_ts: now,
        debt: d.debt.checked_add(interest).ok_or_else(overflow)?,
        // The equity above values the shares at this rate: the event's
        // snapshot is rebased at it, on the shares held now.
        rate_at: rate,
        shares_at: a.cash.shares,
        ..d.clone()
    };
    let event = Box::new(LiquidationEvent {
        version: LIQUIDATION_EVENT_VERSION,
        bump: event_bump,
        trader_account: trader,
        pool,
        policy_revision: a.policy.revision,
        event_seq,
        opened_slot: clock.slot,
        opened_ts: now,
        payer: a.payer.key(),
        stage,
        trigger,
        last_fill_slot: 0,
        last_cover_slot: 0,
        last_progress_ts: now,
        target,
        pending_loss,
        insurance_balance: a.fund.balance_tracked,
        loan_value: 0,
        borrow_limit: 0,
        budget,
        spent: 0,
        reserved_past_bankruptcy: 0,
        markets: event_markets,
        lots: Vec::new(),
        totals: EventTotals::default(),
        snapshot: event_snapshot,
        cover_outcome: crate::state::COVER_NONE,
        repaid_since_fill: false,
        sale: crate::state::EventSale::default(),
        unsellable_mints: Vec::new(),
        recovered_mints: Vec::new(),
        recovered_value: 0,
        unsold_mint: Pubkey::default(),
        unsold_lots: 0,
        loss_adl_marks: Vec::new(),
        hand_off: false,
        backing_records: 0,
        recovery_released: 0,
    });
    let seeds: &[&[u8]] = &[LIQUIDATION_EVENT_SEED, trader.as_ref(), &[event_bump]];
    create_pda(
        &a.payer.to_account_info(),
        &a.event.to_account_info(),
        &a.system_program.to_account_info(),
        LiquidationEvent::LEN,
        seeds,
    )?;
    {
        let mut out = a.event.try_borrow_mut_data()?;
        let mut w: &mut [u8] = &mut out[..];
        event.try_serialize(&mut w)?;
    }

    // The lock replaces the hold; an unused carried budget is now spent.
    a.cash.liquidation_event_seq = event_seq;
    a.cash.hold_until_ts = a.cash.hold_until_ts.min(now);
    a.cash.carried_budget = CARRIED_BUDGET_NONE;
    emit!(LiquidationBegun {
        trader_account: trader,
        pool,
        event_seq,
        stage: stage as u8,
        snapshot_seq: d.snapshot_seq,
        equity,
        mm: d.mm,
        im: d.im,
        target,
        pending_loss,
        budget,
        markets: u8::try_from(event.markets.len()).map_err(|_| overflow())?,
    });
    Ok(())
}

/// The stage a flat account below maintenance begins in. With the auction
/// built its collateral is sold (Sale). Without it there is nothing to sell:
/// the event begins in Reduce, where the event cover runs and the loss then
/// moves to the insurance fund (Reduce → Insurance), never to a sale.
#[cfg(feature = "borrow-auction")]
pub(crate) fn flat_begin_stage() -> LiquidationStage {
    LiquidationStage::Sale
}

#[cfg(not(feature = "borrow-auction"))]
pub(crate) fn flat_begin_stage() -> LiquidationStage {
    LiquidationStage::Reduce
}

#[cfg(test)]
mod tests;
