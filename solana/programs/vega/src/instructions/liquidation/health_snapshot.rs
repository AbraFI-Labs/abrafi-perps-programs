//! The two-part health snapshot of a trader account and its close.
//!
//! - `snapshot_health_positions` (part 1): every held market, read and
//!   validated as the shared cross-health reader reads it, plus each
//!   market's safety feed from the liquidation policy. Signed by the
//!   liquidation key on an account whose equity upper bound is below
//!   maintenance margin, it sets the pre-liquidation hold.
//! - `snapshot_health_collateral` (part 2): cash, collateral and the credit
//!   line, under the same `snapshot_seq` and with nothing worsening since
//!   part 1; it may be rerun alone while part 1 is young.
//! - `close_health_snapshot`: returns the rent.
//!
//! Anyone may write a snapshot (it is computed from chain state only), but
//! a young snapshot can be restarted or closed only by its writer or the
//! liquidation key, and only the liquidation key's snapshot can start a
//! liquidation. Nothing here is pause-gated: it moves no funds.
//!
//! Settlement rate: the `rate` accounts (`settlement_rate`, the staking
//! vault, the sUSDaf mint) come after the fixed accounts. The step runs at
//! the protective reading: the guarded rate when Valid, the (lower) read in
//! Alarm; while Broken it refuses with `SettlementRateUnavailable` (8000)
//! and writes nothing. A refused rate account is `RateSourceInvalid` (9220),
//! an absent one 8000.
use crate::constants::{
    FUNDING_CASH_SEED, FUNDING_COLLATERAL_SEED, CASH_POOL_SEED, FUNDING_PORTFOLIO_SEED,
    HEALTH_SNAPSHOT_SEED, LIQUIDATION_POLICY_SEED, PROTOCOL_CONFIG_SEED, VEGA_STATE_SEED,
};
use crate::{
    clearing_core::{trusted_funded_market, validate_portfolio, ClearingError},
    errors::{LiquidationError, VegaError},
    events::{HealthSnapshotClosed, HealthSnapshotWritten},
    instructions::collateral::collateral_value::{
        balance_values, cross_credit, cross_equity, read_quotes, require_collateral_list,
    },
    instructions::copy::follower::create_pda,
    instructions::debt::debt_margin::{
        atoms_to_cash, borrow_record_address, debt_pool_address, line_required, load_config,
        load_pool_under, load_record, read_debts,
    },
    instructions::settlement::clearing_funding_isolated as compartments,
    instructions::settlement::funded_health::{index_for, leg_margins, price_unavailable},
    // The `__client_accounts_*` / `__cpi_client_accounts_*` modules Anchor
    // generates for the nested `rate` group must be in scope here.
    instructions::settlement::rate_accounts::{
        SettlementRateAccounts, SettlementRateAccountsBumps,
        __client_accounts_settlement_rate_accounts, __cpi_client_accounts_settlement_rate_accounts,
    },
    math::borrow::own_cash,
    math::health_snapshot::{
        divergence_ok, equity_upper_bound, hold_due, leg_upnl, mm_lower_bound,
    },
    math::ssort::SSort as _,
    state::{
        config::{ProtocolConfig, COLLATERAL_RECOGNITION_OFF, PROTOCOL_CONFIG_VERSION},
        funding::{FundingCash, FundingMarket, CashPool, FundingPortfolio},
        FundingCollateral, FundingSettlement, HealthSnapshot, LiquidationEvent, LiquidationPolicy,
        LiquidationStage, PerpMarket,
        SnapshotData, SnapshotMarket, SnapshotMint, TraderAccount, VegaState,
        COLLATERAL_ASSET_SEED, HEALTH_SNAPSHOT_VERSION, MAX_SNAPSHOT_MINTS, SNAPSHOT_COMPLETE,
        SNAPSHOT_PART_POSITIONS,
    },
};
use anchor_lang::prelude::*;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

/// The cash account belongs to this pool, epoch and trader.
pub(crate) fn require_cash(cash: &FundingCash, pool: &Pubkey, epoch: u64, trader: &Pubkey) -> Result<()> {
    require!(
        cash.version == crate::state::funding::FUNDING_CASH_VERSION
            && cash.units == 1
            && cash.epoch == epoch
            && cash.pool == *pool
            && cash.trader_account == *trader,
        ClearingError::Binding
    );
    Ok(())
}

/// Maps a price that cannot be used now to `PriceInvalid`; any other error
/// (a wrong account) keeps its own code.
pub(crate) fn price_error(e: Error) -> Error {
    if price_unavailable(&e) {
        error!(LiquidationError::PriceInvalid)
    } else {
        e
    }
}

// ── Part 1: positions ──

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct SnapshotHealthPositions<'info> {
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
    pub trader_account: Box<Account<'info, TraderAccount>>,
    /// Writable: part 1 by the liquidation key may set the hold.
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    #[account(
        seeds = [FUNDING_PORTFOLIO_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump,
    )]
    pub portfolio: Box<Account<'info, FundingPortfolio>>,
    #[account(
        seeds = [LIQUIDATION_POLICY_SEED, vega_state.key().as_ref(), pool.key().as_ref()],
        bump = policy.bump,
    )]
    pub policy: Box<Account<'info, LiquidationPolicy>>,
    /// CHECK: the trader's `HealthSnapshot` (created here on first use), or
    /// the trader's open `LiquidationEvent` when the liquidation key
    /// refreshes the event's snapshot; bound in the handler.
    #[account(mut)]
    pub snapshot: UncheckedAccount<'info>,
    /// CHECK: the trader's vega-liquidity borrow record address (it may hold
    /// no account); bound to the canonical address in the handler. Its
    /// funded reservation R is part of the hold's equity upper bound.
    pub borrow_record: UncheckedAccount<'info>,
    /// Writes the snapshot and pays a new one's rent.
    #[account(mut)]
    pub signer: Signer<'info>,
    pub system_program: Program<'info, System>,
    /// The trader's settlement account: its queued gain counts toward
    /// maintenance margin in the hold's test, as in every margin check.
    /// Bound by `require_bound`.
    pub settlement: Box<Account<'info, FundingSettlement>>,
    /// The settlement rate the hold's test values the trader's shares at.
    pub rate: SettlementRateAccounts<'info>,
}

/// What part 1 measured.
struct Positions {
    markets: Vec<SnapshotMarket>,
    /// Σ cross uPnL at the mark, IM and MM (exact units, margins rounded up).
    upnl: i128,
    im: i128,
    mm: i128,
    /// Per cross leg, uPnL at the mark and at the safety price.
    legs: Vec<(i128, i128)>,
    /// Σ cross MM at the lower of mark and safety, rounded down.
    mm_lower: i128,
    /// Every held market has a policy row.
    covered: bool,
    /// Some cross leg is held, and whether any of them can be liquidated
    /// now (`begin_liquidation::leg_can_act`).
    any_cross: bool,
    any_cross_can_act: bool,
}

/// Remaining accounts: one (`PerpMarket`, mark feed, `FundingMarket`, safety
/// feed) per position, sorted by market. A market with no policy row is
/// still read (a snapshot never refuses an account for its markets): its
/// safety slot is its own mark feed, whose index stands in for the safety
/// price within the policy's default divergence; such an account is not
/// held. Out of line, so its reads do not
/// share the handler's SBF stack frame. Every account is bound to the key
/// it must have, so a repeated or substituted account is refused.
#[inline(never)]
fn read_positions(
    a: &SnapshotHealthPositions,
    remaining: &[AccountInfo],
    epoch: u64,
    now: i64,
) -> Result<Positions> {
    let p = &a.portfolio;
    validate_portfolio(&p.state)?;
    require!(
        p.version == 2 && p.units == 1 && p.epoch == epoch,
        ClearingError::Binding
    );
    let count = usize::from(p.state.position_count);
    require!(
        remaining.len() == 4 * count,
        LiquidationError::SnapshotMismatch
    );
    let root = a.vega_state.key();
    let pool = a.pool.key();
    let mut ordered: Vec<usize> = (0..count).collect();
    ordered.ssort_by_key(|i| p.state.positions[*i].market.to_bytes());
    let mut out = Positions {
        markets: Vec::with_capacity(count),
        upnl: 0,
        im: 0,
        mm: 0,
        legs: Vec::with_capacity(count),
        mm_lower: 0,
        covered: true,
        any_cross: false,
        any_cross_can_act: false,
    };
    for (i, quad) in ordered.into_iter().zip(remaining.chunks_exact(4)) {
        let x = &p.state.positions[i];
        for ai in quad {
            require!(
                !ai.is_signer && !ai.executable && !ai.is_writable,
                LiquidationError::SnapshotMismatch
            );
        }
        require!(
            quad[0].key() == x.market && *quad[0].owner == crate::ID,
            LiquidationError::SnapshotMismatch
        );
        let m = PerpMarket::try_deserialize(&mut quad[0].try_borrow_data()?.as_ref())?;
        require!(
            m.base_reserves == 0 && m.quote_reserves == 0 && m.sqrt_k == 0,
            ClearingError::Unsupported
        );
        let (safety_feed, divergence_bps) = match a.policy.row(&x.market) {
            Some(row) => (row.safety_feed, row.safety_divergence_bps),
            None => {
                out.covered = false;
                (m.oracle, a.policy.default_safety_divergence_bps)
            }
        };
        require!(
            quad[3].key() == safety_feed,
            LiquidationError::SnapshotMismatch
        );
        let trusted =
            trusted_funded_market(x.market, &m, &quad[1], root, now).map_err(price_error)?;
        let f = index_for(&quad[2], pool, x.market, epoch, now, m.funding_period_secs)
            .map_err(price_error)?;
        let funding_sequence =
            FundingMarket::try_deserialize(&mut quad[2].try_borrow_data()?.as_ref())?.sequence;
        require!(
            crate::oracle_feed::is_feed_account(&quad[3]),
            LiquidationError::SnapshotMismatch
        );
        let safety = crate::oracle_feed::read_index(
            &quad[3].try_borrow_data()?,
            now,
            crate::oracle::effective_max_staleness_secs(m.oracle_max_staleness_secs),
            crate::oracle::effective_max_conf_bps(m.oracle_max_conf_bps),
        )
        .map_err(|_| error!(LiquidationError::PriceInvalid))?
        .price;
        require!(
            divergence_ok(trusted.mark, safety, divergence_bps),
            LiquidationError::SafetyDivergence
        );
        let pending = x
            .quantity
            .checked_mul(f.checked_sub(p.entries[i]).ok_or_else(overflow)?)
            .ok_or_else(overflow)?;
        let at_mark = leg_upnl(x.quantity, x.basis_numerator, pending, trusted.mark)?;
        let at_safety = leg_upnl(x.quantity, x.basis_numerator, pending, safety)?;
        let cross = p.state.position_margin_modes[i] == 0;
        if cross && x.quantity != 0 {
            out.any_cross = true;
            if let Some(row) = a.policy.row(&x.market) {
                let rules = crate::state::market_rules::read_rules(&quad[0].try_borrow_data()?)?;
                out.any_cross_can_act |= crate::instructions::liquidation::begin_liquidation::leg_can_act(
                    &a.policy, row, &rules, now,
                )?;
            }
        }
        let floor = if cross {
            p.state.position_initial_margin_bps[i]
        } else {
            p.state.isolated_initial_margin_bps[i]
        };
        let notional = x
            .quantity
            .checked_abs()
            .and_then(|q| q.checked_mul(i128::from(trusted.mark)))
            .ok_or_else(overflow)?;
        let (need, maintenance) = leg_margins(
            notional,
            floor,
            trusted.initial_bps,
            trusted.maintenance_bps,
            cross,
        )?;
        if cross {
            out.upnl = out.upnl.checked_add(at_mark).ok_or_else(overflow)?;
            out.im = out.im.checked_add(need).ok_or_else(overflow)?;
            out.mm = out.mm.checked_add(maintenance).ok_or_else(overflow)?;
            out.legs.push((at_mark, at_safety));
            let low = mm_lower_bound(
                x.quantity,
                trusted.mark.min(safety),
                trusted.maintenance_bps,
            )?;
            out.mm_lower = out.mm_lower.checked_add(low).ok_or_else(overflow)?;
        }
        out.markets.push(SnapshotMarket {
            market: x.market,
            cross,
            quantity: x.quantity,
            notional: notional.unsigned_abs(),
            anchor_mark: trusted.mark,
            anchor_safety: safety,
            im_req: need.unsigned_abs(),
            mm_req: maintenance.unsigned_abs(),
            funding_sequence,
            upnl: at_mark,
        });
    }
    Ok(out)
}

/// The hold part 1 sets, or 0 for none. Only the liquidation key holds, only
/// when a liquidation could follow (the policy enabled, no global pause;
/// the soft pause stops no liquidation stage, so it does not stop the hold;
/// the reduce stage not paused, every held market in the policy and some
/// cross leg able to act now, as begin judges it), and only when the account's equity upper bound (cash,
/// each position at the more favourable of mark and safety, the line's
/// reservation R, and the queued gain that counts toward maintenance
/// margin in every margin check) is below the maintenance lower bound. A
/// renewal never takes one hold episode past `max_hold_secs`; once that is
/// reached nothing renews until the hold lapses.
#[inline(never)]
fn hold_until(
    a: &SnapshotHealthPositions,
    positions: &Positions,
    now: i64,
    by_key: bool,
    rate: u64,
) -> Result<i64> {
    let p = &a.policy;
    // As begin reads it: the hold is possible while any cross leg can be
    // liquidated now (not halted, past its reopen delay, in its weekly
    // session where that applies), so one closed market never shields the
    // others; a hold no begin could follow would only block the trader. An
    // account with no cross leg is not held back by any market.
    let open = !positions.any_cross || positions.any_cross_can_act;
    let bound_exists = !(a.config.collateral_margin
        && a.config.collateral_recognition == COLLATERAL_RECOGNITION_OFF);
    // An account locked in an event is liquidated by the event, which reads
    // its own snapshot: a hold on it would only block the event's fills.
    let possible = by_key
        && a.cash.liquidation_event_seq == 0
        && p.enabled
        && !a.vega_state.global_pause
        && p.pause_bits & crate::state::PAUSE_REDUCE == 0
        && open
        && positions.covered
        && bound_exists;
    if !possible {
        return Ok(0);
    }
    let debt_pool = debt_pool_address(&a.vega_state.settlement_mint);
    let trader = a.trader_account.key();
    let reserved = match load_record(&a.borrow_record, &debt_pool, &trader)? {
        Some(r) => r.reserved,
        None => 0,
    };
    let scale = |cash_units: u128| -> Result<i128> {
        i128::try_from(cash_units)
            .map_err(|_| overflow())?
            .checked_mul(crate::clearing::BASE_SCALE)
            .ok_or_else(overflow)
    };
    let cash = crate::instructions::liquidation::rate_paths::live_cash_exact(&a.cash, rate)?
    .checked_add(scale(a.settlement.pending_gain()?)?)
    .ok_or_else(overflow)?;
    let bound = equity_upper_bound(cash, &positions.legs, scale(atoms_to_cash(reserved)?)?)?;
    if !hold_due(bound, positions.mm_lower) {
        return Ok(0);
    }
    let until = now
        .checked_add(i64::from(p.snapshot_max_age_secs))
        .ok_or_else(overflow)?;
    if !a.cash.held(now) {
        return Ok(until);
    }
    let cap = a
        .cash
        .hold_started_ts
        .checked_add(i64::from(p.max_hold_secs))
        .ok_or_else(overflow)?;
    let renewed = until.min(cap);
    Ok(if renewed > a.cash.hold_until_ts {
        renewed
    } else {
        0
    })
}

/// Loads the trader's snapshot, or `None` when its address is empty.
fn load_snapshot(ai: &AccountInfo) -> Result<Option<Box<HealthSnapshot>>> {
    if *ai.owner == anchor_lang::system_program::ID && ai.data_is_empty() {
        return Ok(None);
    }
    require!(*ai.owner == crate::ID, LiquidationError::SnapshotMismatch);
    Ok(Some(Box::new(HealthSnapshot::try_deserialize(
        &mut ai.try_borrow_data()?.as_ref(),
    )?)))
}

pub fn snapshot_health_positions<'info>(
    ctx: Context<'_, '_, '_, 'info, SnapshotHealthPositions<'info>>,
    epoch: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    let root = a.vega_state.key();
    let pool = a.pool.key();
    let trader = a.trader_account.key();
    a.pool.require_binding(epoch, &root)?;
    require!(
        a.config.version == PROTOCOL_CONFIG_VERSION && a.policy.pool == pool,
        ClearingError::Binding
    );
    require_cash(&a.cash, &pool, epoch, &trader)?;
    let clock = Clock::get()?;
    let now = clock.unix_timestamp;
    let signer = a.signer.key();
    let by_key = a.config.is_liquidation_signer(&signer);
    // Alarm values at the (lower) read; Broken refuses
    // (`SettlementRateUnavailable`): no snapshot without a value for shares.
    let rate = a.rate.read(&root)?.protective()?;
    let max_age = a.policy.snapshot_max_age_secs;

    if a.snapshot.key() == event_address(&trader) {
        return event_part1(a, ctx.remaining_accounts, epoch, &clock, signer, by_key);
    }
    require!(
        a.snapshot.key() == snapshot_address(&trader),
        LiquidationError::SnapshotMismatch
    );
    let previous = load_snapshot(&a.snapshot)?;
    if let Some(s) = &previous {
        require!(
            s.trader_account == trader && s.version == HEALTH_SNAPSHOT_VERSION,
            LiquidationError::SnapshotMismatch
        );
        // A young snapshot belongs to its writer: an outsider cannot restart
        // the liquidation key's snapshot to delay a liquidation.
        if s.data.young(now, max_age)? {
            require!(
                signer == s.data.writer || by_key,
                LiquidationError::SnapshotLocked
            );
        }
    }

    let positions = Box::new(read_positions(a, ctx.remaining_accounts, epoch, now)?);

    let record_key =
        borrow_record_address(&debt_pool_address(&a.vega_state.settlement_mint), &trader);
    require!(
        a.borrow_record.key() == record_key,
        LiquidationError::SnapshotMismatch
    );
    a.settlement
        .require_bound(a.settlement.key(), pool, epoch, trader)?;
    let hold_until_ts = hold_until(a, &positions, now, by_key, rate)?;

    // Above the snapshot this one replaces and the last snapshot that set a
    // hold (the cash account records only that one). A closed snapshot that
    // set no hold is not remembered, so a later snapshot may reuse its
    // sequence: sequences are unique among the open and held snapshots only.
    let last = previous
        .as_ref()
        .map_or(0, |s| s.data.snapshot_seq)
        .max(a.cash.hold_snapshot_seq);
    let seq = last.checked_add(1).ok_or_else(overflow)?;
    let data = SnapshotData {
        snapshot_seq: seq,
        parts_done: SNAPSHOT_PART_POSITIONS,
        writer: signer,
        health_seq_at: a.cash.health_seq,
        risk_epoch_at: a.config.risk_epoch,
        funding_publications_at: a.pool.funding_publications,
        part1_slot: clock.slot,
        part1_ts: now,
        equity: positions.upnl,
        im: positions.im.unsigned_abs(),
        mm: positions.mm.unsigned_abs(),
        markets: positions.markets,
        ..SnapshotData::default()
    };
    let (payer, bump) = match &previous {
        Some(s) => (s.payer, s.bump),
        None => {
            let (_, bump) =
                Pubkey::find_program_address(&[HEALTH_SNAPSHOT_SEED, trader.as_ref()], &crate::ID);
            let seeds: &[&[u8]] = &[HEALTH_SNAPSHOT_SEED, trader.as_ref(), &[bump]];
            create_pda(
                &a.signer.to_account_info(),
                &a.snapshot.to_account_info(),
                &a.system_program.to_account_info(),
                HealthSnapshot::LEN,
                seeds,
            )?;
            (signer, bump)
        }
    };
    let snapshot = Box::new(HealthSnapshot {
        version: HEALTH_SNAPSHOT_VERSION,
        bump,
        trader_account: trader,
        pool,
        payer,
        data,
    });
    {
        let mut out = a.snapshot.try_borrow_mut_data()?;
        // A rewrite starts from zeros, so no byte of an earlier, longer
        // snapshot is left behind.
        out.fill(0);
        let mut w: &mut [u8] = &mut out[..];
        snapshot.try_serialize(&mut w)?;
    }
    if hold_until_ts != 0 {
        if !a.cash.held(now) {
            a.cash.hold_started_ts = now;
        }
        a.cash.hold_until_ts = hold_until_ts;
        a.cash.hold_snapshot_seq = seq;
    }
    emit!(HealthSnapshotWritten {
        trader_account: trader,
        snapshot_seq: seq,
        part: 1,
        writer: signer,
        equity: positions.upnl,
        im: positions.im.unsigned_abs(),
        mm: positions.mm.unsigned_abs(),
        hold_until_ts,
    });
    Ok(())
}

// ── Part 2: cash, collateral and debt ──

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct SnapshotHealthCollateral<'info> {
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
    pub trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    #[account(
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = funding_collateral.bump,
    )]
    pub funding_collateral: Box<Account<'info, FundingCollateral>>,
    #[account(
        seeds = [LIQUIDATION_POLICY_SEED, vega_state.key().as_ref(), pool.key().as_ref()],
        bump = policy.bump,
    )]
    pub policy: Box<Account<'info, LiquidationPolicy>>,
    /// CHECK: the trader's `HealthSnapshot`, or its open `LiquidationEvent`
    /// (liquidation key only); bound and loaded in the handler.
    #[account(mut)]
    pub snapshot: UncheckedAccount<'info>,
    /// The writer of part 1 or the liquidation key.
    pub signer: Signer<'info>,
    /// The settlement rate part 2 values the trader's shares at; recorded
    /// in the snapshot (`rate_at`, `shares_at`).
    pub rate: SettlementRateAccounts<'info>,
}

/// Remaining accounts: one (`CollateralAsset`, price) pair per held mint in
/// list order while collateral counts, then vega-liquidity's config, the
/// debt pool and the trader's borrow record when the line is read
/// (`line_required`).
pub fn snapshot_health_collateral<'info>(
    ctx: Context<'_, '_, '_, 'info, SnapshotHealthCollateral<'info>>,
    epoch: u64,
    snapshot_seq: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    let remaining = ctx.remaining_accounts;
    let root = a.vega_state.key();
    let pool = a.pool.key();
    let trader = a.trader_account.key();
    a.pool.require_binding(epoch, &root)?;
    require!(
        a.config.version == PROTOCOL_CONFIG_VERSION && a.policy.pool == pool,
        ClearingError::Binding
    );
    require_cash(&a.cash, &pool, epoch, &trader)?;
    require_collateral_list(&a.funding_collateral, pool, epoch, trader)?;
    let clock = Clock::get()?;
    let now = clock.unix_timestamp;
    let signer = a.signer.key();
    let by_key = a.config.is_liquidation_signer(&signer);
    // Alarm values at the (lower) read; Broken refuses
    // (`SettlementRateUnavailable`).
    let rate = a.rate.read(&root)?.protective()?;
    let mut target = SnapshotTarget::load(&a.snapshot, &trader, &pool, &a.cash, by_key)?;
    let d = target.data();
    require!(
        d.parts_done >= SNAPSHOT_PART_POSITIONS && d.snapshot_seq == snapshot_seq,
        LiquidationError::SnapshotPartOrder
    );
    require!(
        signer == d.writer || by_key,
        LiquidationError::SnapshotLocked
    );
    require!(
        a.cash.health_seq == d.health_seq_at,
        LiquidationError::SnapshotPartOrder
    );
    require!(
        a.config.risk_epoch == d.risk_epoch_at
            && a.pool.funding_publications == d.funding_publications_at,
        LiquidationError::SnapshotSettingsChanged
    );
    let age = now.checked_sub(d.part1_ts).ok_or_else(overflow)?;
    require!(
        age <= i64::from(a.policy.snapshot_max_age_secs),
        LiquidationError::SnapshotPartOrder
    );

    let counts = a.config.collateral_margin;
    let recognition = a.config.collateral_recognition;
    let list = &a.funding_collateral;
    let balances = if counts {
        list.balances.clone()
    } else {
        Vec::new()
    };
    require!(
        balances.len() <= MAX_SNAPSHOT_MINTS,
        LiquidationError::SnapshotMismatch
    );
    let needs_line = line_required(list.has_debt, !balances.is_empty(), recognition);
    let pairs_len = 2 * balances.len();
    let debt_len = if needs_line { 3 } else { 0 };
    require!(
        remaining.len() == pairs_len + debt_len,
        LiquidationError::SnapshotMismatch
    );
    let (pairs, debt_accounts) = remaining.split_at(pairs_len);
    let mints: Vec<Pubkey> = balances.iter().map(|b| b.mint).collect();
    for (mint, pair) in mints.iter().zip(pairs.chunks_exact(2)) {
        let (entry, _) = Pubkey::find_program_address(
            &[COLLATERAL_ASSET_SEED, root.as_ref(), mint.as_ref()],
            &crate::ID,
        );
        require!(pair[0].key() == entry, LiquidationError::SnapshotMismatch);
    }
    let quotes = read_quotes(root, &mints, pairs, now)?;
    let values = balance_values(&quotes, &balances, None)?;
    let settlement_mint = a.vega_state.settlement_mint;
    let [line] = read_debts(
        &settlement_mint,
        [(trader, needs_line)],
        recognition,
        debt_accounts,
        now,
    )?;
    let debt_rate_bps = if needs_line {
        let config = load_config(&debt_accounts[0], &settlement_mint)?;
        let debt_pool =
            load_pool_under(&debt_accounts[1], &settlement_mint, &debt_accounts[0].key())?;
        debt_pool.quote_line_accrual(now, &config)?.0.rate_bps
    } else {
        0
    };
    let cash_state = crate::instructions::liquidation::rate_paths::usd_state(&a.cash, rate)?;
    let h = cross_credit(cash_state, &values, line.debt)?;
    let recognized = line.recognized(h)?;
    let cash_part = compartments::exact(cross_equity(cash_state, &values, &line)?)?;
    let cash_at = compartments::exact(cash_state)?;
    let positions: i128 = d
        .markets()
        .iter()
        .filter(|m| m.cross)
        .try_fold(0i128, |acc, m| acc.checked_add(m.upnl))
        .ok_or_else(overflow)?;
    let equity = positions.checked_add(cash_part).ok_or_else(overflow)?;
    let band = a
        .policy
        .rows()
        .iter()
        .map(|r| r.snapshot_price_band_bps)
        .max()
        .unwrap_or(10_000);

    let d = target.data_mut();
    d.parts_done = SNAPSHOT_COMPLETE;
    d.quote_credit_at = a.cash.quote_credit_total;
    d.collateral_credit_at = a.cash.collateral_credit_total;
    d.quote_debit_at = a.cash.quote_debit_total;
    d.rate_revision_at = 0;
    d.debt_rate_bps = debt_rate_bps;
    d.accrual_ts = now;
    d.part2_slot = clock.slot;
    d.completed_ts = now;
    d.equity = equity;
    d.recognized_collateral = recognized;
    d.debt = line.debt;
    d.cash_at = cash_at;
    d.collateral_h = h;
    d.principal = line.principal;
    d.reserved = line.reserved;
    d.recognition = recognition;
    d.own_cash_at = own_cash(cash_at, line.debt);
    d.collateral_band_bps = band;
    d.collateral_counts = counts;
    d.rate_at = rate;
    d.shares_at = a.cash.shares;
    d.mints = quotes
        .iter()
        .zip(values.iter())
        .map(|(q, v)| SnapshotMint {
            mint: q.mint,
            price: q.price.unwrap_or(0),
            decimals: q.decimals,
            haircut_bps: q.haircut_bps,
            share_bps: q.share_bps,
            value: v.value,
        })
        .collect();
    emit!(HealthSnapshotWritten {
        trader_account: trader,
        snapshot_seq,
        part: 2,
        writer: d.writer,
        equity,
        im: d.im,
        mm: d.mm,
        hold_until_ts: 0,
    });
    target.store(&a.snapshot)
}

// ── The event's snapshot ──

/// The trader's `HealthSnapshot` address.
pub(crate) fn snapshot_address(trader: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(&[HEALTH_SNAPSHOT_SEED, trader.as_ref()], &crate::ID).0
}

/// The trader's `LiquidationEvent` address.
fn event_address(trader: &Pubkey) -> Pubkey {
    crate::state::liquidation_event_address(trader).0
}

/// The trader's open event, bound to this pool and to the cash account's
/// lock. Only the liquidation key writes an event's snapshot.
fn load_open_event(
    ai: &AccountInfo,
    trader: &Pubkey,
    pool: &Pubkey,
    cash: &FundingCash,
    by_key: bool,
) -> Result<Box<LiquidationEvent>> {
    require!(by_key, LiquidationError::NotLiquidationKey);
    require!(
        *ai.owner == crate::ID && !ai.data_is_empty(),
        LiquidationError::EventMismatch
    );
    let e = Box::new(LiquidationEvent::try_deserialize(
        &mut ai.try_borrow_data()?.as_ref(),
    )?);
    require!(
        e.trader_account == *trader
            && e.pool == *pool
            && e.event_seq != 0
            && e.event_seq == cash.liquidation_event_seq
            && e.stage != LiquidationStage::Closed,
        LiquidationError::EventMismatch
    );
    Ok(e)
}

/// What part 2 completes: a `HealthSnapshot` or the open event's snapshot.
enum SnapshotTarget {
    Health(Box<HealthSnapshot>),
    Event(Box<LiquidationEvent>),
}

impl SnapshotTarget {
    fn load(
        ai: &AccountInfo,
        trader: &Pubkey,
        pool: &Pubkey,
        cash: &FundingCash,
        by_key: bool,
    ) -> Result<Self> {
        if ai.key() == event_address(trader) {
            return Ok(Self::Event(load_open_event(ai, trader, pool, cash, by_key)?));
        }
        require!(
            ai.key() == snapshot_address(trader) && *ai.owner == crate::ID,
            LiquidationError::SnapshotMismatch
        );
        let s = Box::new(HealthSnapshot::try_deserialize(
            &mut ai.try_borrow_data()?.as_ref(),
        )?);
        require!(
            s.trader_account == *trader && s.pool == *pool && s.version == HEALTH_SNAPSHOT_VERSION,
            LiquidationError::SnapshotMismatch
        );
        Ok(Self::Health(s))
    }

    fn data(&self) -> &SnapshotData {
        match self {
            Self::Health(s) => &s.data,
            Self::Event(e) => &e.snapshot,
        }
    }

    fn data_mut(&mut self) -> &mut SnapshotData {
        match self {
            Self::Health(s) => &mut s.data,
            Self::Event(e) => &mut e.snapshot,
        }
    }

    fn store(&self, ai: &AccountInfo) -> Result<()> {
        let mut out = ai.try_borrow_mut_data()?;
        let mut w: &mut [u8] = &mut out[..];
        match self {
            Self::Health(s) => s.try_serialize(&mut w),
            Self::Event(e) => e.try_serialize(&mut w),
        }
    }
}

/// Part 1 into the open event: the liquidation key refreshes the event's
/// snapshot (it never sets a hold: the account is already locked).
#[inline(never)]
fn event_part1(
    a: &mut SnapshotHealthPositions,
    remaining: &[AccountInfo],
    epoch: u64,
    clock: &Clock,
    signer: Pubkey,
    by_key: bool,
) -> Result<()> {
    let trader = a.trader_account.key();
    let mut event = load_open_event(&a.snapshot, &trader, &a.pool.key(), &a.cash, by_key)?;
    let positions = Box::new(read_positions(a, remaining, epoch, clock.unix_timestamp)?);
    let seq = event
        .snapshot
        .snapshot_seq
        .checked_add(1)
        .ok_or_else(overflow)?;
    event.snapshot = SnapshotData {
        snapshot_seq: seq,
        parts_done: SNAPSHOT_PART_POSITIONS,
        writer: signer,
        health_seq_at: a.cash.health_seq,
        risk_epoch_at: a.config.risk_epoch,
        funding_publications_at: a.pool.funding_publications,
        part1_slot: clock.slot,
        part1_ts: clock.unix_timestamp,
        equity: positions.upnl,
        im: positions.im.unsigned_abs(),
        mm: positions.mm.unsigned_abs(),
        markets: positions.markets,
        ..SnapshotData::default()
    };
    // In Reduce the last cover was classified at the older prices and fills
    // may follow: the stage steps need a cover judged on this snapshot. From
    // Repay on the account takes no liquidation fill and the classification
    // (pool shortage, deferral, a loss the line cannot cover) is about the
    // line and the pool, not the prices: a refresh, which a lot open makes
    // necessary, keeps it, so a sale is never sized as if it were lost.
    if event.stage == crate::state::LiquidationStage::Reduce {
        event.cover_outcome = crate::state::COVER_NONE;
    }
    {
        let mut out = a.snapshot.try_borrow_mut_data()?;
        let mut w: &mut [u8] = &mut out[..];
        event.try_serialize(&mut w)?;
    }
    emit!(HealthSnapshotWritten {
        trader_account: trader,
        snapshot_seq: seq,
        part: 1,
        writer: signer,
        equity: positions.upnl,
        im: positions.im.unsigned_abs(),
        mm: positions.mm.unsigned_abs(),
        hold_until_ts: 0,
    });
    Ok(())
}

// ── Close ──

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct CloseHealthSnapshot<'info> {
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
    #[account(
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), snapshot.trader_account.as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    #[account(
        mut,
        seeds = [HEALTH_SNAPSHOT_SEED, snapshot.trader_account.as_ref()],
        bump = snapshot.bump,
    )]
    pub snapshot: Box<Account<'info, HealthSnapshot>>,
    /// CHECK: receives the rent; must be the snapshot's payer.
    #[account(
        mut,
        address = snapshot.payer @ LiquidationError::SnapshotMismatch,
    )]
    pub payer: UncheckedAccount<'info>,
    pub signer: Signer<'info>,
}

/// The liquidation key closes any snapshot while no event uses the account;
/// the payer closes its own once it is older than the max age.
pub fn close_health_snapshot(ctx: Context<CloseHealthSnapshot>, epoch: u64) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    a.pool.require_binding(epoch, &a.vega_state.key())?;
    require!(
        a.config.version == PROTOCOL_CONFIG_VERSION && a.policy.pool == a.pool.key(),
        ClearingError::Binding
    );
    let signer = a.signer.key();
    let now = Clock::get()?.unix_timestamp;
    let by_key = a.config.is_liquidation_signer(&signer);
    require!(
        a.snapshot.pool == a.pool.key(),
        LiquidationError::SnapshotMismatch
    );
    let young = a.snapshot.data.young(now, a.policy.snapshot_max_age_secs)?;
    let allowed =
        a.cash.liquidation_event_seq == 0 && (by_key || (signer == a.snapshot.payer && !young));
    require!(allowed, LiquidationError::SnapshotLocked);
    emit!(HealthSnapshotClosed {
        trader_account: a.snapshot.trader_account,
        snapshot_seq: a.snapshot.data.snapshot_seq,
        closed_by: signer,
    });
    a.snapshot.close(a.payer.to_account_info())
}
