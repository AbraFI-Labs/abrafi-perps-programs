//! A market's shared liquidation round (one per market, every event in the
//! market shares it):
//!
//! - `next_liquidation_round`: closes the last round (a side whose quota was
//!   at least one lot and that filled nothing failed; any fill is progress)
//!   and opens the next with the keeper's declared depth per side. The quota
//!   is capped by the open demand, the depth share and the notional cap,
//!   floored to lots. A hold never counts as a failed round. Sent inside an
//!   open round while a hold is on (the market halted or inside a status
//!   change's reopen delay, the weekly window or its reopen delay where it
//!   applies to the market, the global pause, the reduce-stage pause, or the
//!   round's prices unusable: the mark or the row's safety feed stale or
//!   invalid, or the two diverging past the row's limit), it only ends that
//!   round at once (`void_open_round`), with the signer and every binding
//!   still checked: a side with quota and no fill is voided, a side with a
//!   fill closes normally at the next open. A hold the keeper reports only
//!   after it ended is read from state at the next open (`round_hold`) with
//!   the same effect.
//! - `allocate_fair_shares`: splits one side's quota between the events
//!   counted at the open, pro rata by remaining size, floored; the whole lots
//!   the flooring leaves go one each to the longest-waiting, then oldest,
//!   events. It reads only the round account and runs once per round.
//!
//! Both are signed by the liquidation key and move no funds.
use crate::constants::{
    CASH_POOL_SEED, LIQUIDATION_POLICY_SEED, PROTOCOL_CONFIG_SEED, VEGA_STATE_SEED,
};
use crate::{
    clearing_core::{trusted_funded_market, ClearingError},
    errors::{LiquidationError, MarketRulesError, VegaError},
    events::{FairSharesAllocated, LiquidationRoundOpened, LiquidationRoundVoided},
    instructions::liquidation::configure_liquidation_policy::{
        check_round, load_market, round_address,
    },
    instructions::liquidation::health_snapshot::price_error,
    math::health_snapshot::divergence_ok,
    math::liquidation::{
        close_round_side, next_round_seq, next_rounds_waited, round_hold, side_quota,
        RoundHolds, Session, SideStreak, VOID_GLOBAL_PAUSE, VOID_MARKET_STATUS, VOID_PRICE,
        VOID_REDUCE_PAUSE, VOID_SESSION,
    },
    state::{
        config::{ProtocolConfig, PROTOCOL_CONFIG_VERSION},
        funding::CashPool,
        market_rules::{read_rules, MarketRules, MarketStatus},
        with_round, LiquidationEvent, LiquidationMarketRound, LiquidationPolicy, PolicyMarket, PerpMarket,
        RoundSide, VegaState, NO_DEMAND_SLOT, PAUSE_REDUCE, ROUND_SIDES,
    },
};
use anchor_lang::prelude::*;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

/// The bindings both instructions check first: the pool, config and policy
/// bound, the liquidation key, and the market's row.
#[allow(clippy::too_many_arguments)]
fn require_bound(
    config: &ProtocolConfig,
    pool: &CashPool,
    policy: &LiquidationPolicy,
    epoch: u64,
    root: &Pubkey,
    pool_key: &Pubkey,
    signer: &Pubkey,
    market: &Pubkey,
) -> Result<PolicyMarket> {
    pool.require_binding(epoch, root)?;
    require!(
        config.version == PROTOCOL_CONFIG_VERSION && policy.pool == *pool_key,
        ClearingError::Binding
    );
    require!(
        config.is_liquidation_signer(signer),
        LiquidationError::NotLiquidationKey
    );
    policy
        .row(market)
        .copied()
        .ok_or_else(|| error!(LiquidationError::MarketNotInPolicy))
}

/// The bindings, then the gates of the fair-share allocation: no global
/// pause (the soft pause stops no liquidation stage), the policy enabled
/// and the reduce stage not paused.
#[allow(clippy::too_many_arguments)]
fn require_open(
    vega_state: &VegaState,
    config: &ProtocolConfig,
    pool: &CashPool,
    policy: &LiquidationPolicy,
    epoch: u64,
    root: &Pubkey,
    pool_key: &Pubkey,
    signer: &Pubkey,
    market: &Pubkey,
) -> Result<PolicyMarket> {
    let row = require_bound(config, pool, policy, epoch, root, pool_key, signer, market)?;
    require!(!vega_state.global_pause, VegaError::Paused);
    require!(policy.enabled, LiquidationError::PolicyDisabled);
    require!(
        policy.pause_bits & PAUSE_REDUCE == 0,
        LiquidationError::StagePaused
    );
    Ok(row)
}

/// The hold on now that stops every liquidation fill in the market, as its
/// void reason and the error an open refuses with, or `None`: the global
/// pause, the reduce-stage pause, the market halted, inside the reopen
/// delay after its last status change, or outside its weekly session (where
/// the window applies to it). Unusable prices are `price_hold`.
fn market_hold(
    vega_state: &VegaState,
    policy: &LiquidationPolicy,
    row: &PolicyMarket,
    rules: &MarketRules,
    now: i64,
) -> Result<Option<(u8, Error)>> {
    if vega_state.global_pause {
        return Ok(Some((VOID_GLOBAL_PAUSE, error!(VegaError::Paused))));
    }
    if policy.pause_bits & PAUSE_REDUCE != 0 {
        return Ok(Some((VOID_REDUCE_PAUSE, error!(LiquidationError::StagePaused))));
    }
    if rules.status == MarketStatus::Halted {
        return Ok(Some((VOID_MARKET_STATUS, error!(MarketRulesError::MarketHalted))));
    }
    let reopened = rules
        .status_changed_ts
        .checked_add(i64::from(policy.reopen_delay_secs))
        .ok_or_else(overflow)?;
    if now < reopened {
        return Ok(Some((VOID_MARKET_STATUS, error!(LiquidationError::SessionClosed))));
    }
    if row.session(policy, now)? != Session::Open {
        return Ok(Some((VOID_SESSION, error!(LiquidationError::SessionClosed))));
    }
    Ok(None)
}

/// The market's round account, canonical for (pool, market) and writable.
fn require_round(ai: &AccountInfo, pool: &Pubkey, market: &Pubkey) -> Result<()> {
    let (key, _) = round_address(pool, market);
    require!(
        ai.key() == key && ai.is_writable,
        LiquidationError::RoundAccountMismatch
    );
    check_round(ai, pool, market)
}

// ── Open the next round ──

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct NextLiquidationRound<'info> {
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
    /// CHECK: the canonical `PerpMarket` under this root (`load_market`).
    pub perp_market: UncheckedAccount<'info>,
    /// CHECK: the market's mark feed, bound to the market in the handler.
    pub oracle: UncheckedAccount<'info>,
    /// CHECK: the policy row's safety feed, bound in the handler.
    pub safety_feed: UncheckedAccount<'info>,
    /// CHECK: the market's `LiquidationMarketRound`, bound in the handler.
    #[account(mut)]
    pub round: UncheckedAccount<'info>,
    /// The liquidation key.
    pub signer: Signer<'info>,
}

/// Remaining accounts: events of this pool waiting in this market without a
/// demand record (writable), to be given one freed since.
pub fn next_liquidation_round<'info>(
    ctx: Context<'_, '_, '_, 'info, NextLiquidationRound<'info>>,
    epoch: u64,
    book_depth_q: [u64; ROUND_SIDES],
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    let root = a.vega_state.key();
    let pool = a.pool.key();
    let market_key = a.perp_market.key();
    // The bindings first: the void-only path below runs under the holds
    // that refuse an open, but never for another key or account.
    let row = require_bound(
        &a.config,
        &a.pool,
        &a.policy,
        epoch,
        &root,
        &pool,
        &a.signer.key(),
        &market_key,
    )?;
    // Disabling the policy is an admin switch, not a hold: it refuses.
    require!(a.policy.enabled, LiquidationError::PolicyDisabled);
    let market = load_market(&a.perp_market, &market_key, &root)?;
    require_round(&a.round, &pool, &market_key)?;
    let now = Clock::get()?.unix_timestamp;
    let rules = read_rules(&a.perp_market.try_borrow_data()?)?;
    let p = &a.policy;
    let lot = market.min_order_size;
    // No fill can run under a hold, so a round it interrupts must not count
    // as failed: inside an open round it is voided now; outside one the open
    // refuses with the hold's own error.
    let hold = market_hold(&a.vega_state, p, &row, &rules, now)?;
    let price_blocked = price_hold(&a.oracle, &a.safety_feed, &market, &row, market_key, root, now)?;
    let reason = match &hold {
        Some((reason, _)) => Some(*reason),
        None => price_blocked.then_some(VOID_PRICE),
    };
    if let Some(reason) = reason {
        if let Some(event) = void_open_round(&a.round, lot, &pool, &market_key, now, reason)? {
            emit!(event);
            return Ok(());
        }
    }
    if let Some((_, refused)) = hold {
        return Err(refused);
    }
    let mark = read_prices(&a.oracle, &a.safety_feed, &market, &row, market_key, root, now)?;

    let holds = RoundHolds {
        round_started_ts: 0,
        round_ends_ts: 0,
        global_unpaused_ts: a.vega_state.global_unpaused_ts,
        reduce_unpaused_ts: p.reduce_unpaused_ts,
        status_changed_ts: rules.status_changed_ts,
        reopen_delay_secs: p.reopen_delay_secs,
        window: row.window(p),
    };
    let remaining = ctx.remaining_accounts;
    let (opened, voided) = with_round(&a.round, |round| {
        open_round(round, &row, &book_depth_q, mark, lot, now, &holds, remaining, &pool, &market_key)
    })?;
    if let Some(voided) = voided {
        emit!(voided);
    }
    emit!(opened);
    Ok(())
}

/// Closes the last round and opens the next in place; returns its event,
/// and the void event when a hold overlapped the last round (`holds`, its
/// round times filled in here) and voided a side that filled nothing.
#[allow(clippy::too_many_arguments)]
fn open_round(
    round: &mut LiquidationMarketRound,
    row: &PolicyMarket,
    book_depth_q: &[u64; ROUND_SIDES],
    mark: u64,
    lot: u64,
    now: i64,
    holds: &RoundHolds,
    waiting: &[AccountInfo],
    pool: &Pubkey,
    market_key: &Pubkey,
) -> Result<(LiquidationRoundOpened, Option<LiquidationRoundVoided>)> {
    require!(
        now >= round.round_ends_ts(),
        LiquidationError::RoundNotReady
    );
    require!(
        round.sides.iter().any(|s| s.open_events() > 0),
        LiquidationError::NoLiquidationDemand
    );
    let last_seq = round.round_seq();
    let last_started = round.round_started_ts();
    let last_ends = round.round_ends_ts();
    let had_round = last_ends != 0;
    let held = if had_round {
        round_hold(&RoundHolds {
            round_started_ts: last_started,
            round_ends_ts: last_ends,
            ..*holds
        })?
    } else {
        None
    };
    let mut quotas = [0u64; ROUND_SIDES];
    let mut streaks = [0u32; ROUND_SIDES];
    let mut open = [0u64; ROUND_SIDES];
    let mut filled_q = [0u64; ROUND_SIDES];
    let mut voided = [false; ROUND_SIDES];
    for (s, side) in round.sides.iter_mut().enumerate() {
        if had_round {
            filled_q[s] = side.filled_q();
            // A side that filled nothing under a hold is voided: its streak
            // neither grows nor resets. A side with a fill closes normally.
            if held.is_some() && side.quota_q() >= lot && side.filled_q() == 0 {
                voided[s] = true;
            } else {
                close_side(side, lot, last_seq, last_started)?;
            }
        }
        let quota = side_quota(
            side.open_remaining_q(),
            book_depth_q[s],
            row.depth_share_bps,
            row.max_round_notional,
            mark,
            lot,
        )?;
        open_side(side, book_depth_q[s], quota);
        quotas[s] = quota;
        streaks[s] = side.fail_streak();
        open[s] = side.open_remaining_q();
    }
    let round_seq = next_round_seq(last_seq, quotas, lot)?;
    let ends = now
        .checked_add(i64::from(row.round_interval_secs))
        .ok_or_else(overflow)?;
    round.set_round_seq(round_seq);
    round.set_round_started_ts(now);
    round.set_round_ends_ts(ends);
    let given = give_records(round, waiting, pool, market_key)?;
    let voided_event = match held {
        Some(reason) if voided.iter().any(|v| *v) => Some(LiquidationRoundVoided {
            pool: *pool,
            perp_market: *market_key,
            round_seq: last_seq,
            round_started_ts: last_started,
            scheduled_end_ts: last_ends,
            voided_ts: now,
            filled_q,
            voided,
            reason,
        }),
        _ => None,
    };
    let opened = LiquidationRoundOpened {
        pool: *pool,
        perp_market: *market_key,
        round_seq,
        round_started_ts: now,
        round_ends_ts: ends,
        declared_depth_q: *book_depth_q,
        quota_q: quotas,
        open_remaining_q: open,
        fail_streak: streaks,
        records_given: given,
    };
    Ok((opened, voided_event))
}

/// Whether the round's prices cannot be used now: the mark stale or
/// invalid, the row's safety feed unreadable (stale, or refused for its
/// confidence, exponent or time stamp), or the two diverging past the row's
/// limit, the conditions on which `liquidation_fill` refuses
/// (`PriceInvalid`, `SafetyDivergence`). A wrong account is still its own
/// error (`ClearingError::Binding` and the market's checks).
#[inline(never)]
fn price_hold(
    oracle: &AccountInfo,
    safety_feed: &AccountInfo,
    market: &PerpMarket,
    row: &PolicyMarket,
    market_key: Pubkey,
    root: Pubkey,
    now: i64,
) -> Result<bool> {
    require!(
        safety_feed.key() == row.safety_feed && crate::oracle_feed::is_feed_account(safety_feed),
        ClearingError::Binding
    );
    let mark = match trusted_funded_market(market_key, market, oracle, root, now) {
        Ok(t) => t.mark,
        Err(e) if crate::instructions::settlement::funded_health::price_unavailable(&e) => {
            return Ok(true)
        }
        Err(e) => return Err(e),
    };
    let Ok(safety) = crate::oracle_feed::read_index(
        &safety_feed.try_borrow_data()?,
        now,
        crate::oracle::effective_max_staleness_secs(market.oracle_max_staleness_secs),
        crate::oracle::effective_max_conf_bps(market.oracle_max_conf_bps),
    ) else {
        return Ok(true);
    };
    Ok(!divergence_ok(mark, safety.price, row.safety_divergence_bps))
}

/// Inside an open round (started, not yet ended) under a hold (`reason`),
/// ends the round now. A side whose quota is at least one lot and that
/// filled nothing is voided: its quota goes to zero, so the next open closes
/// it as "less than one lot" and its streak neither grows nor resets. A side
/// with any fill keeps quota and fill and closes normally at the next open
/// (its streak resets: any fill is progress). Fills already made stand (the
/// events' remaining sizes keep them); no fill can follow, the round having
/// ended. Returns `None`, changing nothing, when no round is open: before
/// the first round, between rounds, or at or after the round's scheduled
/// end (`now >= round_ends_ts`), when the next open reads the hold from
/// state (`round_hold`) or refuses while it lasts.
#[inline(never)]
fn void_open_round(
    round_ai: &AccountInfo,
    lot: u64,
    pool: &Pubkey,
    market_key: &Pubkey,
    now: i64,
    reason: u8,
) -> Result<Option<LiquidationRoundVoided>> {
    with_round(round_ai, |round| {
        if round.round_ends_ts() == 0 || now >= round.round_ends_ts() {
            return Ok(None);
        }
        let mut filled_q = [0u64; ROUND_SIDES];
        let mut voided = [false; ROUND_SIDES];
        for (s, side) in round.sides.iter_mut().enumerate() {
            filled_q[s] = side.filled_q();
            if side.filled_q() == 0 {
                voided[s] = side.quota_q() >= lot;
                side.set_quota_q(0);
            }
        }
        let event = LiquidationRoundVoided {
            pool: *pool,
            perp_market: *market_key,
            round_seq: round.round_seq(),
            round_started_ts: round.round_started_ts(),
            scheduled_end_ts: round.round_ends_ts(),
            voided_ts: now,
            filled_q,
            voided,
            reason,
        };
        round.set_round_ends_ts(now);
        Ok(Some(event))
    })
}

/// The market's mark, after the mark and the row's safety feed are both
/// fresh and agree.
#[inline(never)]
pub(crate) fn read_prices(
    oracle: &AccountInfo,
    safety_feed: &AccountInfo,
    market: &PerpMarket,
    row: &PolicyMarket,
    market_key: Pubkey,
    root: Pubkey,
    now: i64,
) -> Result<u64> {
    let trusted = trusted_funded_market(market_key, market, oracle, root, now).map_err(price_error)?;
    require!(
        safety_feed.key() == row.safety_feed && crate::oracle_feed::is_feed_account(safety_feed),
        ClearingError::Binding
    );
    let safety = crate::oracle_feed::read_index(
        &safety_feed.try_borrow_data()?,
        now,
        crate::oracle::effective_max_staleness_secs(market.oracle_max_staleness_secs),
        crate::oracle::effective_max_conf_bps(market.oracle_max_conf_bps),
    )
    .map_err(|_| error!(LiquidationError::PriceInvalid))?
    .price;
    require!(
        divergence_ok(trusted.mark, safety, row.safety_divergence_bps),
        LiquidationError::SafetyDivergence
    );
    Ok(trusted.mark)
}

/// Closes the last round on one side: no fill grows the streak, any fill
/// ends it, a quota below one lot changes nothing.
pub(crate) fn close_side(side: &mut RoundSide, lot: u64, round_seq: u64, started: i64) -> Result<()> {
    let streak = close_round_side(
        SideStreak {
            fail_streak: side.fail_streak(),
            streak_start_seq: side.streak_start_seq(),
            streak_start_ts: side.streak_start_ts(),
        },
        side.quota_q(),
        side.filled_q(),
        lot,
        round_seq,
        started,
    )?;
    side.set_fail_streak(streak.fail_streak);
    side.set_streak_start_seq(streak.streak_start_seq);
    side.set_streak_start_ts(streak.streak_start_ts);
    Ok(())
}

/// Opens one side: the depth and quota, nothing filled, and the demand at
/// the open (the fair split's base) copied from each live record.
pub(crate) fn open_side(side: &mut RoundSide, depth: u64, quota: u64) {
    side.set_declared_depth_q(depth);
    side.set_quota_q(quota);
    side.set_filled_q(0);
    side.set_open_remaining_at_open_q(side.open_remaining_q());
    side.set_events_at_open(side.open_events());
    for r in side.records.iter_mut().filter(|r| r.live == 1) {
        let left = r.remaining_q();
        r.set_remaining_at_open_q(left);
        r.set_fair_lots(0);
        r.set_filled_this_round(0);
    }
}

/// Gives each waiting event of this market a freed record on its side.
/// Each account must be a canonical event of this pool that counts demand
/// here without a record; anything else is refused (`EventMismatch`).
fn give_records(
    round: &mut LiquidationMarketRound,
    events: &[AccountInfo],
    pool: &Pubkey,
    market: &Pubkey,
) -> Result<u8> {
    let mut given: u8 = 0;
    for ai in events {
        require!(
            *ai.owner == crate::ID && ai.is_writable && !ai.is_signer,
            LiquidationError::EventMismatch
        );
        let mut event =
            Box::new(LiquidationEvent::try_deserialize(&mut ai.try_borrow_data()?.as_ref())?);
        let (key, _) = crate::state::liquidation_event_address(&event.trader_account);
        require!(
            ai.key() == key && event.pool == *pool,
            LiquidationError::EventMismatch
        );
        let event_seq = event.event_seq;
        let entry = event
            .markets
            .iter_mut()
            .find(|m| m.market == *market && m.demand_counted && m.demand_slot == NO_DEMAND_SLOT)
            .ok_or_else(|| error!(LiquidationError::EventMismatch))?;
        let side = &mut round.sides[usize::from(entry.side)];
        let Some(i) = side.free_record() else {
            continue;
        };
        let r = &mut side.records[i];
        *r = Default::default();
        r.set_event_seq(event_seq);
        r.set_remaining_q(entry.remaining);
        r.set_remaining_at_open_q(entry.remaining);
        r.live = 1;
        entry.demand_slot = u8::try_from(i).map_err(|_| overflow())?;
        let mut out = ai.try_borrow_mut_data()?;
        let mut w: &mut [u8] = &mut out[..];
        event.try_serialize(&mut w)?;
        given = given.checked_add(1).ok_or_else(overflow)?;
    }
    Ok(given)
}

// ── Allocate one side's fair shares ──

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct AllocateFairShares<'info> {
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
    /// CHECK: the canonical `PerpMarket` under this root (`load_market`); its
    /// lot sizes the shares.
    pub perp_market: UncheckedAccount<'info>,
    /// CHECK: the market's `LiquidationMarketRound`, bound in the handler.
    #[account(mut)]
    pub round: UncheckedAccount<'info>,
    /// The liquidation key.
    pub signer: Signer<'info>,
}

/// What one side's allocation gave.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Allocation {
    pub events: u16,
    pub leftover_lots: u64,
}

/// Allocates `side`'s fair shares in place: pass 1 takes each record counted
/// at the open, with its pro-rata part `lots_floor(quota × remaining / D)`
/// (`D` the side's demand at the open, so the part of an event that left or
/// has no record is not handed to the others pro rata), rounded down; the
/// whole lots the parts leave go one each, in priority order (most rounds
/// waited, then lowest event sequence, the oldest). Shares are written in
/// lots. The same split as `math::liquidation::fair_shares`, computed in
/// 128-bit arithmetic (`quota × remaining` is below 2^128) so a full table
/// of 128 records fits one instruction. A record not counted at the open
/// keeps its wait.
pub(crate) fn allocate_side(side: &mut RoundSide, lot: u64) -> Result<Allocation> {
    require!(lot > 0, MarketRulesError::InvalidMarketRules);
    let quota = side.quota_q();
    let total = u128::from(side.open_remaining_at_open_q());
    // (record, rounds waited, event sequence, pro-rata part)
    let mut active: Vec<(usize, u8, u64, u64)> = Vec::with_capacity(side.records.len());
    let mut demand: u128 = 0;
    let mut parts: u64 = 0;
    for (i, r) in side.records.iter().enumerate() {
        let rem = r.remaining_at_open_q();
        if r.live != 1 || rem == 0 {
            continue;
        }
        demand = demand
            .checked_add(u128::from(rem))
            .ok_or_else(overflow)?;
        // Records above the side's demand at the open would let the parts
        // pass the quota: fail closed.
        require!(demand <= total, LiquidationError::FairShareOrder);
        // rem ≤ total, so the part is at most the quota.
        let part = u64::try_from(u128::from(quota) * u128::from(rem) / total)
            .map_err(|_| overflow())?;
        let part = part - part % lot;
        parts = parts.checked_add(part).ok_or_else(overflow)?;
        active.push((i, r.rounds_waited, r.event_seq(), part));
    }
    let left = quota
        .checked_sub(parts)
        .ok_or_else(|| error!(LiquidationError::FairShareOrder))?;
    let mut leftover = left / lot;
    let leftover_lots = leftover.min(u64::try_from(active.len()).map_err(|_| overflow())?);
    active.sort_unstable_by_key(|x| (core::cmp::Reverse(x.1), x.2));
    for (i, rounds_waited, _, part) in &active {
        let mut share = *part;
        if leftover > 0 {
            share = share.checked_add(lot).ok_or_else(overflow)?;
            leftover -= 1;
        }
        let r = &mut side.records[*i];
        // Saturated: a share above u32::MAX lots (a tiny lot on a huge
        // demand) is understated, never raised, so the shares stay within
        // the quota and the allocation never fails on size.
        r.set_fair_lots(u32::try_from(share / lot).unwrap_or(u32::MAX));
        r.set_filled_this_round(0);
        // A round with no quota starves nobody: waits move only when there
        // was at least a lot to share.
        if quota >= lot {
            r.rounds_waited = next_rounds_waited(*rounds_waited, share == 0)?;
        }
    }
    Ok(Allocation {
        events: u16::try_from(active.len()).map_err(|_| overflow())?,
        leftover_lots,
    })
}

pub fn allocate_fair_shares(
    ctx: Context<AllocateFairShares>,
    epoch: u64,
    side: u8,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    let root = a.vega_state.key();
    let pool = a.pool.key();
    let market_key = a.perp_market.key();
    require_open(
        &a.vega_state,
        &a.config,
        &a.pool,
        &a.policy,
        epoch,
        &root,
        &pool,
        &a.signer.key(),
        &market_key,
    )?;
    let s = usize::from(side);
    require!(s < ROUND_SIDES, LiquidationError::PolicyValueInvalid);
    let market = load_market(&a.perp_market, &market_key, &root)?;
    require_round(&a.round, &pool, &market_key)?;
    let now = Clock::get()?.unix_timestamp;
    let event = with_round(&a.round, |round| {
        let started = round.round_started_ts();
        // Only inside an open round, once per round and side.
        require!(
            round.round_ends_ts() != 0
                && now < round.round_ends_ts()
                && round.allocated_ts(s) != started,
            LiquidationError::FairShareOrder
        );
        let got = allocate_side(&mut round.sides[s], market.min_order_size)?;
        round.set_allocated_ts(s, started);
        Ok(FairSharesAllocated {
            pool,
            perp_market: market_key,
            side,
            round_seq: round.round_seq(),
            quota_q: round.sides[s].quota_q(),
            events: got.events,
            leftover_lots: got.leftover_lots,
        })
    })?;
    emit!(event);
    Ok(())
}

#[cfg(test)]
mod tests;
