//! Setters for a market's risk settings and trading rules, and for the
//! protocol-wide risk caps.
//!
//! - `update_market_risk`: the config authority rewrites every risk field of a
//!   market at once, against the rules revision it read, under the live-change
//!   policy (`live_change_allowed`).
//! - `set_maintenance_raise_step`: the config authority sets how far a
//!   maintenance margin may rise while its market trades.
//! - `set_market_change_timing`: the config authority sets the window those
//!   raises add up in and how long a market must stay restricted before a
//!   larger change.
//! - `set_market_status`: the config authority sets any status; the pause key
//!   may only make a market stricter.
//! - `set_designated_maker`: the config authority adds, updates or removes a
//!   designated maker.
//! - `set_protocol_risk_caps`: the config authority sets the three `VegaState`
//!   caps.
//!
//! None of them moves money, so none is paused: an operator must be able to
//! halt a market, or tighten its risk, while the protocol is paused.
use crate::constants::{PERP_MARKET_SEED, VEGA_STATE_SEED};
use crate::{
    errors::{MarketRulesError, SettlementError, VegaError},
    events::{
        DesignatedMakerSet, MaintenanceRaiseStepSet, MarketChangeTimingSet, MarketRiskUpdated,
        MarketStatusChanged, ProtocolRiskCapsSet,
    },
    instructions::admin::{
        list_funding_market::{validate_params, FundingMarketParams},
        pause::pause_signer,
    },
    state::{
        config::*,
        market_rules::{self, DesignatedMaker, MarketRules, MarketStatus, MAX_DESIGNATED_MAKERS},
        PerpMarket, VegaState,
    },
};
use anchor_lang::prelude::*;

/// Every risk field `update_market_risk` sets. There are no optional fields:
/// the caller resends the values it keeps, so one signed update fully states
/// the market's risk.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarketRiskUpdate {
    /// Leverage ceiling in units of 1/10,000 (10,000 = 1x).
    pub max_leverage: u32,
    pub initial_margin_bps: u16,
    pub maintenance_margin_bps: u16,
    pub max_oi_per_side: u64,
    pub taker_fee_ppm: u16,
    pub maker_fee_ppm: i16,
    pub dmm_maker_fee_ppm: i16,
    /// The lot.
    pub min_order_size: u64,
    pub tick_size: u64,
    pub min_notional: u64,
    pub customer_cap_bps: u16,
    pub max_fill_deviation_bps: u16,
    pub max_ioc_lifetime_secs: u32,
    pub oracle_max_conf_bps: u64,
    pub oracle_max_staleness_secs: i64,
}

/// A listed market of this root, bound by its PDA and its stored root.
#[derive(Accounts)]
pub struct UpdateMarketRisk<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
        seeds = [PERP_MARKET_SEED, &perp_market.market_index.to_le_bytes()],
        bump = perp_market.bump,
        constraint = perp_market.vega_state == vega_state.key() @ VegaError::Unauthorized,
    )]
    pub perp_market: Box<Account<'info, PerpMarket>>,
    #[account(
        constraint = authority.key() == vega_state.effective_config_authority() @ VegaError::Unauthorized,
    )]
    pub authority: Signer<'info>,
    /// Writable: the change advances `risk_epoch`, so a health snapshot
    /// read under the old setting is refused.
    #[account(
        mut,
        seeds = [crate::constants::PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, crate::state::config::ProtocolConfig>>,
    #[account(
        seeds = [crate::constants::CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &pool.epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, crate::state::funding::CashPool>>,
    /// CHECK: the pool's liquidation policy address (it may hold no
    /// account). While liquidation is enabled the market's row must stay
    /// within its bounds at the new risk values.
    #[account(
        seeds = [crate::constants::LIQUIDATION_POLICY_SEED, vega_state.key().as_ref(), pool.key().as_ref()],
        bump,
    )]
    pub liquidation_policy: UncheckedAccount<'info>,
    /// CHECK: the market's `FundingMarket` in `pool`, bound in the handler:
    /// the policy read is the market's own pool's.
    pub funding_market: UncheckedAccount<'info>,
}

#[derive(Accounts)]
pub struct SetMaintenanceRaiseStep<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    #[account(
        constraint = authority.key() == vega_state.effective_config_authority() @ VegaError::Unauthorized,
    )]
    pub authority: Signer<'info>,
}

/// The same accounts as `SetMaintenanceRaiseStep`, kept as its own context
/// so each setter's interface can change on its own.
#[derive(Accounts)]
pub struct SetMarketChangeTiming<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    #[account(
        constraint = authority.key() == vega_state.effective_config_authority() @ VegaError::Unauthorized,
    )]
    pub authority: Signer<'info>,
}

#[derive(Accounts)]
pub struct SetMarketStatus<'info> {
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
        mut,
        seeds = [PERP_MARKET_SEED, &perp_market.market_index.to_le_bytes()],
        bump = perp_market.bump,
        constraint = perp_market.vega_state == vega_state.key() @ VegaError::Unauthorized,
    )]
    pub perp_market: Box<Account<'info, PerpMarket>>,
    /// The config authority or the pause key; checked in the handler.
    pub authority: Signer<'info>,
    #[account(
        seeds = [crate::constants::CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &pool.epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, crate::state::funding::CashPool>>,
    /// CHECK: the pool's liquidation policy address (it may hold no
    /// account). While liquidation is enabled a market becomes Active only
    /// with a policy row.
    #[account(
        seeds = [crate::constants::LIQUIDATION_POLICY_SEED, vega_state.key().as_ref(), pool.key().as_ref()],
        bump,
    )]
    pub liquidation_policy: UncheckedAccount<'info>,
    /// CHECK: the market's `FundingMarket` in `pool`, bound in the handler:
    /// the policy read is the market's own pool's.
    pub funding_market: UncheckedAccount<'info>,
}

#[derive(Accounts)]
pub struct SetDesignatedMaker<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
        seeds = [PERP_MARKET_SEED, &perp_market.market_index.to_le_bytes()],
        bump = perp_market.bump,
        constraint = perp_market.vega_state == vega_state.key() @ VegaError::Unauthorized,
    )]
    pub perp_market: Box<Account<'info, PerpMarket>>,
    #[account(
        constraint = authority.key() == vega_state.effective_config_authority() @ VegaError::Unauthorized,
    )]
    pub authority: Signer<'info>,
}

#[derive(Accounts)]
pub struct SetProtocolRiskCaps<'info> {
    #[account(
        mut,
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        constraint = authority.key() == vega_state.effective_config_authority() @ VegaError::Unauthorized,
    )]
    pub authority: Signer<'info>,
    /// Writable: the change advances `risk_epoch`, so a health snapshot
    /// read under the old setting is refused.
    #[account(
        mut,
        seeds = [crate::constants::PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, crate::state::config::ProtocolConfig>>,
}

/// The market's current rules. A compact market, or one whose rules were
/// never written, has none and cannot be updated.
fn current_rules(market: &Account<PerpMarket>) -> Result<MarketRules> {
    market_rules::read_rules(&market.to_account_info().try_borrow_data()?)
}

/// Write `rules` to the market's rules region only. Anchor's exit then
/// rewrites the typed prefix, which never overlaps it.
fn store_rules(market: &Account<PerpMarket>, rules: &MarketRules) -> Result<()> {
    market_rules::write_rules(&mut market.to_account_info().try_borrow_mut_data()?, rules)
}

fn bump(revision: u64) -> Result<u64> {
    revision
        .checked_add(1)
        .ok_or_else(|| error!(VegaError::MathOverflow))
}

/// The update checked exactly as a listing with the market's own name and
/// funding period, which this setter cannot change.
fn as_listing(market: &PerpMarket, u: &MarketRiskUpdate) -> FundingMarketParams {
    FundingMarketParams {
        name: market.name,
        max_oi_per_side: u.max_oi_per_side,
        funding_period_secs: market.funding_period_secs,
        taker_fee_ppm: u.taker_fee_ppm,
        maker_fee_ppm: u.maker_fee_ppm,
        max_leverage: u.max_leverage,
        initial_margin_bps: u.initial_margin_bps,
        maintenance_margin_bps: u.maintenance_margin_bps,
        min_order_size: u.min_order_size,
        oracle_max_conf_bps: u.oracle_max_conf_bps,
        oracle_max_staleness_secs: u.oracle_max_staleness_secs,
        tick_size: u.tick_size,
        min_notional: u.min_notional,
        customer_cap_bps: u.customer_cap_bps,
        max_fill_deviation_bps: u.max_fill_deviation_bps,
        max_ioc_lifetime_secs: u.max_ioc_lifetime_secs,
        dmm_maker_fee_ppm: u.dmm_maker_fee_ppm,
    }
}

/// The live-change settings of the config, read once per update.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LiveChangeLimits {
    /// Largest maintenance-margin rise an active market may take, per update
    /// and in total within one window.
    pub step_bps: u16,
    pub window_secs: u32,
    /// How long the market must have held its current restricted status.
    pub min_restricted_secs: u32,
}

impl LiveChangeLimits {
    pub(crate) fn of(config: &ProtocolConfig) -> Self {
        Self {
            step_bps: config.maintenance_raise_step_bps,
            window_secs: config.maintenance_raise_window_secs,
            min_restricted_secs: config.min_restricted_secs,
        }
    }
}

/// Whether the config can be read for the live-change policy: the current
/// version, and a step, window and minimum within their bounds. A zero
/// window would open a new window on every update, and a zero minimum would
/// need no restriction time. The version check matches every other reader
/// of the config.
pub(crate) fn live_change_config_valid(config: &ProtocolConfig) -> bool {
    config.version == PROTOCOL_CONFIG_VERSION
        && ProtocolConfig::maintenance_raise_step_valid(config.maintenance_raise_step_bps)
        && ProtocolConfig::market_change_timing_valid(
            config.maintenance_raise_window_secs,
            config.min_restricted_secs,
        )
}

/// The live-change policy for one update of a market whose stored rules are
/// `rules` (status, its time stamp and the raise window), at `now`. Every
/// change takes effect at once (signed orders carry no rules revision), and
/// the config authority's multisig time lock is the notice for all of them.
/// Returns the raise window to store.
///
/// - A maintenance-margin raise on an active market is limited to the step,
///   both for this update and in total within the window: the margin may end
///   at most `step_bps` above the lowest margin the window has seen (its
///   value when the window opened, lowered by every cut since), so several
///   updates in one transaction or one day cannot add up to more. Every
///   accepted raise moves the window's start to its own time and keeps the
///   base, so the window closes only after `window_secs` with no raise: no
///   two raises less than a window apart add up to more than one step, and
///   two full raises cannot straddle a window's end. The next raise after a
///   closed window opens a new one at the current margin (an update that
///   raises nothing opens none and moves no start).
/// - A larger raise needs the market reduce-only or halted, and held so for
///   at least `min_restricted_secs`: a raise can make open accounts
///   liquidatable at once, and the wait gives traders time to reduce. Any
///   minimum above zero keeps a status change and the raise out of one
///   transaction; the default of an hour also keeps them out of one
///   multisig batch. Once allowed, the window reopens at the new margin.
/// - Any tick or lot change needs the market halted for the same minimum:
///   resting orders would fall off the grid, so the book is cleared first.
///
/// Fees, initial margin, leverage, caps, the fill band, the IOC lifetime,
/// the minimum notional, the oracle tolerances and a maintenance-margin cut
/// change live.
pub(crate) fn live_change_allowed(
    rules: &MarketRules,
    limits: LiveChangeLimits,
    now: i64,
    old: (u16, u64, u64),
    new: (u16, u64, u64),
) -> Result<(u16, i64)> {
    let (old_mm, old_tick, old_lot) = old;
    let (new_mm, new_tick, new_lot) = new;
    let held_for = now.saturating_sub(rules.status_changed_ts);
    let held_long_enough = held_for >= i64::from(limits.min_restricted_secs);
    if new_tick != old_tick || new_lot != old_lot {
        require!(
            rules.status == MarketStatus::Halted,
            MarketRulesError::GridChangeNeedsHaltedMarket
        );
        require!(held_long_enough, MarketRulesError::MarketRestrictedTooShort);
    }
    // A clock behind the window's start (never expected) keeps the window.
    let window_open = rules.mm_window_start_ts != 0
        && now.saturating_sub(rules.mm_window_start_ts) < i64::from(limits.window_secs);
    let (base, start) = if window_open {
        (rules.mm_window_base_bps, rules.mm_window_start_ts)
    } else {
        (old_mm, now)
    };
    let raise = new_mm.saturating_sub(old_mm);
    let since_start = new_mm.saturating_sub(base);
    if raise <= limits.step_bps && since_start <= limits.step_bps {
        // Only a raise opens a window: an update that raises nothing (fees
        // only, or a cut) leaves none, so no window starts at a time no
        // raise chose.
        if !window_open && raise == 0 {
            return Ok((new_mm, 0));
        }
        // A raise restarts the window at its own time with the base kept,
        // so the window ends a full `window_secs` after the latest raise: a
        // fixed window would let the rest of a step land just before its
        // end and a full step just after, about two steps within seconds.
        // A cut or a fee-only update keeps the start.
        let start = if raise > 0 { now } else { start };
        // After a cut the base follows the margin down, so later raises are
        // measured from the lowest margin of the window: a cut and raises
        // back may not climb further than one step above it.
        return Ok((base.min(new_mm), start));
    }
    if rules.status == MarketStatus::Active {
        require!(
            raise <= limits.step_bps,
            MarketRulesError::MaintenanceRaiseNeedsRestrictedMarket
        );
        return err!(MarketRulesError::MaintenanceRaiseWindowExceeded);
    }
    require!(held_long_enough, MarketRulesError::MarketRestrictedTooShort);
    Ok((new_mm, now))
}

/// Compare-and-increment: the update applies only to the revision its signer
/// read, so a queued multisig proposal built on stale values fails instead of
/// silently reverting a newer change. `fee_revision` also increments when any
/// fee rate changes, so each fill can record which fee schedule it paid.
/// The live-change policy (`live_change_allowed`) is checked before any write.
pub fn update_market_risk(
    ctx: Context<UpdateMarketRisk>,
    expected_revision: u64,
    update: MarketRiskUpdate,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    require!(
        live_change_config_valid(&ctx.accounts.config),
        MarketRulesError::MarketChangeConfigInvalid
    );
    let market = &mut ctx.accounts.perp_market;
    let mut rules = current_rules(market)?;
    require!(
        expected_revision == rules.revision,
        MarketRulesError::StaleMarketRevision
    );
    validate_params(&as_listing(market, &update))?;
    let (window_base, window_start) = live_change_allowed(
        &rules,
        LiveChangeLimits::of(&ctx.accounts.config),
        Clock::get()?.unix_timestamp,
        (market.maintenance_margin_bps, rules.tick, market.min_order_size),
        (update.maintenance_margin_bps, update.tick_size, update.min_order_size),
    )?;
    crate::instructions::liquidation::configure_liquidation_policy::require_listed_in(
        &ctx.accounts.funding_market,
        &ctx.accounts.pool.key(),
        &market.key(),
    )?;
    require_policy_row_holds(
        &ctx.accounts.liquidation_policy,
        &market.key(),
        &market.oracle,
        &update,
    )?;
    let fee_changed = update.taker_fee_ppm != market.taker_fee_ppm
        || update.maker_fee_ppm != market.maker_fee_ppm
        || update.dmm_maker_fee_ppm != rules.dmm_maker_fee_ppm;
    rules.tick = update.tick_size;
    rules.min_notional = update.min_notional;
    rules.customer_cap_bps = update.customer_cap_bps;
    rules.max_fill_deviation_bps = update.max_fill_deviation_bps;
    rules.max_ioc_lifetime_secs = update.max_ioc_lifetime_secs;
    rules.dmm_maker_fee_ppm = update.dmm_maker_fee_ppm;
    rules.mm_window_base_bps = window_base;
    rules.mm_window_start_ts = window_start;
    rules.revision = bump(rules.revision)?;
    if fee_changed {
        rules.fee_revision = bump(rules.fee_revision)?;
    }
    store_rules(market, &rules)?;
    market.max_leverage = update.max_leverage;
    market.initial_margin_bps = update.initial_margin_bps;
    market.maintenance_margin_bps = update.maintenance_margin_bps;
    market.max_oi_per_side = update.max_oi_per_side;
    market.taker_fee_ppm = update.taker_fee_ppm;
    market.maker_fee_ppm = update.maker_fee_ppm;
    market.min_order_size = update.min_order_size;
    market.oracle_max_conf_bps = update.oracle_max_conf_bps;
    market.oracle_max_staleness_secs = update.oracle_max_staleness_secs;
    emit!(MarketRiskUpdated {
        perp_market: market.key(),
        revision: rules.revision,
        fee_revision: rules.fee_revision,
        update,
        authority: ctx.accounts.authority.key(),
    });
    ctx.accounts.config.bump_risk_epoch()?;
    Ok(())
}

/// While the pool's liquidation is enabled, the market's policy row must
/// stay within its bounds (`check_market`) at the new maintenance margin and
/// oracle staleness: a row checked only when it was set or verified would
/// otherwise charge a fee or accept a slippage at or above a lowered
/// maintenance margin, or read snapshots older than a lowered staleness.
/// The update is refused instead, so liquidation itself is never stopped.
fn require_policy_row_holds(
    policy: &AccountInfo,
    market: &Pubkey,
    oracle: &Pubkey,
    update: &MarketRiskUpdate,
) -> Result<()> {
    let Some(p) = crate::state::liquidation_policy::read_optional(policy)? else {
        return Ok(());
    };
    let Some(row) = p.row(market).filter(|_| p.enabled) else {
        return Ok(());
    };
    crate::state::check_market(
        row,
        update.maintenance_margin_bps,
        oracle,
        crate::oracle::effective_max_staleness_secs(update.oracle_max_staleness_secs),
        p.snapshot_max_age_secs,
    )
}

/// Whether `by_pause_key` may move a market from `old` to `new`. The config
/// authority may set any status. The pause key may only make a market
/// stricter, so a leaked pause key can halt markets but never reopen one.
pub(crate) fn status_change_allowed(by_pause_key: bool, old: MarketStatus, new: MarketStatus) -> bool {
    !by_pause_key || new > old
}

/// Neither `revision` nor `fee_revision` changes: the status is not part of
/// `MarketRiskUpdate`, so a pending risk update stays valid across a halt.
pub fn set_market_status(ctx: Context<SetMarketStatus>, status: u8) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let by = ctx.accounts.authority.key();
    let Some(by_pause_key) = pause_signer(
        &by,
        &ctx.accounts.vega_state.effective_config_authority(),
        &ctx.accounts.config.pause_authority,
    ) else {
        return err!(SettlementError::NotPauseAuthority);
    };
    let new = MarketStatus::from_u8(status)
        .ok_or_else(|| error!(MarketRulesError::InvalidMarketStatus))?;
    let market = &ctx.accounts.perp_market;
    let mut rules = current_rules(market)?;
    let old = rules.status;
    // An unchanged status is refused so its time stamp is never reset.
    require!(new != old, MarketRulesError::MarketStatusUnchanged);
    require!(
        status_change_allowed(by_pause_key, old, new),
        SettlementError::NotPauseAuthority
    );
    crate::instructions::liquidation::configure_liquidation_policy::require_listed_in(
        &ctx.accounts.funding_market,
        &ctx.accounts.pool.key(),
        &market.key(),
    )?;
    if new == MarketStatus::Active {
        let uncovered = crate::state::liquidation_policy::read_optional(
            &ctx.accounts.liquidation_policy,
        )?
        .is_some_and(|p| p.enabled && p.row(&market.key()).is_none());
        require!(!uncovered, crate::errors::LiquidationError::MarketNotCovered);
    }
    let ts = Clock::get()?.unix_timestamp;
    rules.status = new;
    rules.status_changed_ts = ts;
    store_rules(market, &rules)?;
    emit!(MarketStatusChanged {
        perp_market: market.key(),
        old: old as u8,
        new: new as u8,
        authority: by,
        by_pause_key,
        ts,
    });
    Ok(())
}

/// Add (`designated`), update or remove `trader_account` in `rules`. Entries
/// stay packed at the front so the unused slots are zero, as decoding requires.
/// `rules` is left unchanged on a refusal.
pub(crate) fn apply_designated(
    rules: &mut MarketRules,
    trader_account: Pubkey,
    allocation_notional: u64,
    designated: bool,
) -> Result<()> {
    let mut next = *rules;
    edit_designated(&mut next, trader_account, allocation_notional, designated)?;
    // Also refuses the default key, which can never be a trader account.
    require!(next.is_valid(), MarketRulesError::InvalidMarketRules);
    *rules = next;
    Ok(())
}

fn edit_designated(
    rules: &mut MarketRules,
    trader_account: Pubkey,
    allocation_notional: u64,
    designated: bool,
) -> Result<()> {
    let count = usize::from(rules.designated_count);
    let at = rules.designated[..count]
        .iter()
        .position(|d| d.trader_account == trader_account);
    match (designated, at) {
        (true, Some(i)) => rules.designated[i].allocation_notional = allocation_notional,
        (true, None) => {
            require!(
                count < MAX_DESIGNATED_MAKERS,
                MarketRulesError::TooManyDesignatedMakers
            );
            rules.designated[count] = DesignatedMaker {
                trader_account,
                allocation_notional,
            };
            rules.designated_count += 1;
        }
        (false, Some(i)) => {
            rules.designated.copy_within(i + 1..count, i);
            rules.designated[count - 1] = DesignatedMaker::default();
            rules.designated_count -= 1;
        }
        // Removing a maker that is not listed is refused, so a mistaken
        // proposal shows up instead of passing as a no-op.
        (false, None) => return err!(MarketRulesError::InvalidMarketRules),
    }
    Ok(())
}

/// The designated rate and the allocation apply from the next fill, so
/// `fee_revision` increments on every change.
pub fn set_designated_maker(
    ctx: Context<SetDesignatedMaker>,
    trader_account: Pubkey,
    allocation_notional: u64,
    designated: bool,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let market = &ctx.accounts.perp_market;
    let mut rules = current_rules(market)?;
    apply_designated(&mut rules, trader_account, allocation_notional, designated)?;
    rules.fee_revision = bump(rules.fee_revision)?;
    store_rules(market, &rules)?;
    emit!(DesignatedMakerSet {
        perp_market: market.key(),
        trader_account,
        allocation_notional,
        designated,
        designated_count: rules.designated_count,
        fee_revision: rules.fee_revision,
        authority: ctx.accounts.authority.key(),
    });
    Ok(())
}

/// Sets the live maintenance-raise step. The value is governance's; the program
/// only bounds it (`MAX_MAINTENANCE_RAISE_STEP_BPS`) and refuses a no-op.
pub fn set_maintenance_raise_step(ctx: Context<SetMaintenanceRaiseStep>, step_bps: u16) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    require!(
        ProtocolConfig::maintenance_raise_step_valid(step_bps),
        MarketRulesError::MaintenanceRaiseStepAboveMax
    );
    let config = &mut ctx.accounts.config;
    let old = config.maintenance_raise_step_bps;
    require!(old != step_bps, MarketRulesError::MaintenanceRaiseStepUnchanged);
    config.maintenance_raise_step_bps = step_bps;
    emit!(MaintenanceRaiseStepSet {
        old_step_bps: old,
        new_step_bps: step_bps,
        authority: ctx.accounts.authority.key(),
    });
    Ok(())
}

/// Sets the live-raise window and the restricted minimum. The values are
/// governance's; the program only bounds them (`market_change_timing_valid`) and
/// refuses a no-op. A shorter window or minimum applies to windows and
/// restrictions already running.
pub fn set_market_change_timing(
    ctx: Context<SetMarketChangeTiming>,
    window_secs: u32,
    min_restricted_secs: u32,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    require!(
        ProtocolConfig::market_change_timing_valid(window_secs, min_restricted_secs),
        MarketRulesError::MarketChangeTimingInvalid
    );
    let config = &mut ctx.accounts.config;
    let old = (config.maintenance_raise_window_secs, config.min_restricted_secs);
    require!(
        old != (window_secs, min_restricted_secs),
        MarketRulesError::MarketChangeTimingUnchanged
    );
    config.maintenance_raise_window_secs = window_secs;
    config.min_restricted_secs = min_restricted_secs;
    emit!(MarketChangeTimingSet {
        old_window_secs: old.0,
        new_window_secs: window_secs,
        old_min_restricted_secs: old.1,
        new_min_restricted_secs: min_restricted_secs,
        authority: ctx.accounts.authority.key(),
    });
    Ok(())
}

/// Lowering a cap below the current exposure is allowed: the fill checks the
/// caps only on an increase, so reductions still go through. `global_oi_cap`
/// and `per_user_notional_cap` are off at 0; `max_total_oi` has no off value,
/// and 0 refuses every increase.
pub fn set_protocol_risk_caps(
    ctx: Context<SetProtocolRiskCaps>,
    global_oi_cap: u64,
    max_total_oi: u64,
    per_user_notional_cap: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let s = &mut ctx.accounts.vega_state;
    let old = (s.global_oi_cap, s.max_total_oi, s.per_user_notional_cap);
    s.global_oi_cap = global_oi_cap;
    s.max_total_oi = max_total_oi;
    s.per_user_notional_cap = per_user_notional_cap;
    emit!(ProtocolRiskCapsSet {
        old_global_oi_cap: old.0,
        old_max_total_oi: old.1,
        old_per_user_notional_cap: old.2,
        global_oi_cap,
        max_total_oi,
        per_user_notional_cap,
        authority: ctx.accounts.authority.key(),
    });
    ctx.accounts.config.bump_risk_epoch()?;
    Ok(())
}

#[cfg(test)]
mod tests;
