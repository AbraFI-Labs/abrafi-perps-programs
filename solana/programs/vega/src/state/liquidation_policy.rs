//! The liquidation policy of one cash pool: the global settings and one
//! row per liquidatable market. Every value is bounded so that no setting
//! can stall liquidation (a window that never opens, a round that never
//! ends, an ADL streak that can never be reached, a snapshot that expires
//! before it can be used).
use crate::errors::LiquidationError;
use crate::math::liquidation::{
    weekly_session, Session, DEFAULT_REOPEN_DELAY_SECS, DEFAULT_WEEKLY_WINDOW_END,
    DEFAULT_WEEKLY_WINDOW_START, MAX_REOPEN_DELAY_SECS, MAX_TARGET_HEALTH_BPS,
    MIN_TARGET_HEALTH_BPS, SECONDS_PER_WEEK,
};
use anchor_lang::prelude::*;

pub use crate::constants::LIQUIDATION_POLICY_SEED;

pub const LIQUIDATION_POLICY_VERSION: u8 = 1;
/// Market rows one policy holds.
pub const MAX_POLICY_MARKETS: usize = 64;
const MAX_BPS: u16 = 10_000;

/// A hold episode lasts at most three max ages (ours).
pub const DEFAULT_MAX_HOLD_SECS: u32 = 3 * DEFAULT_SNAPSHOT_MAX_AGE_SECS;
/// Upper bound of `max_hold_secs`, in max ages.
pub const MAX_HOLD_MAX_AGES: u32 = 6;
/// A market without a policy row: mark and index of its own feed within
/// 1%, band 0.5% (ours, conservative).
pub const DEFAULT_SAFETY_DIVERGENCE_BPS: u16 = 100;
pub const DEFAULT_SNAPSHOT_PRICE_BAND_BPS: u16 = 50;
/// Rows one `VerifyMarkets` call checks: 3 accounts each (market, round,
/// funding market), 7 fixed accounts, the program and ComputeBudget keep
/// the call under 64 account locks.
pub const MAX_VERIFY_CHUNK: usize = 16;

/// Stop at maintenance margin: the target is 10,000 bps of the account's
/// maintenance requirement.
pub const DEFAULT_TARGET_HEALTH_BPS: u16 = MIN_TARGET_HEALTH_BPS;
/// The escape is due after a week without progress.
pub const DEFAULT_ESCAPE_AFTER_SECS: u32 = 604_800;
/// Begin needs part 2 of the snapshot at most this many slots old.
pub const DEFAULT_BEGIN_PART2_MAX_SLOTS: u8 = 2;
/// A snapshot (and the hold its part 1 sets) lasts this long.
pub const DEFAULT_SNAPSHOT_MAX_AGE_SECS: u32 = 10;
/// A collateral price feed silent this long (and at least a liquidation
/// lot's life) lets the liquidation key record its mint as unsellable: an
/// hour by default, never less, at most a week (ours). A short outage must
/// not send collateral to the recovery vault.
pub const DEFAULT_FEED_SILENT_SECS: u32 = 3_600;
pub const MIN_FEED_SILENT_SECS: u32 = 3_600;
pub const MAX_FEED_SILENT_SECS: u32 = 7 * 86_400;
/// Consecutive liquidation lots of one mint that end their life without a
/// single purchase before the event records the mint as unsellable.
pub const DEFAULT_UNSOLD_LOTS_BEFORE_UNSELLABLE: u8 = 3;
pub const MAX_UNSOLD_LOTS_BEFORE_UNSELLABLE: u8 = 10;

/// The weekly window may close liquidation for at most three days.
pub const MAX_WEEKLY_WINDOW_SECS: u32 = 3 * 86_400;
/// The escape delay, when on, lies in [1 day, 30 days].
pub const MIN_ESCAPE_AFTER_SECS: u32 = 86_400;
pub const MAX_ESCAPE_AFTER_SECS: u32 = 30 * 86_400;
/// Upper bound of `begin_part2_max_slots`.
pub const MAX_BEGIN_PART2_SLOTS: u8 = 32;
/// Upper bound of `snapshot_max_age_secs`: the default oracle staleness
/// limit, so a snapshot is never older than a price a live read accepts.
pub const MAX_SNAPSHOT_MAX_AGE_SECS: u32 = 60;
/// A round lasts at most an hour.
pub const MAX_ROUND_INTERVAL_SECS: u32 = 3_600;
/// `rounds_before_position_adl × round_interval_secs` is at most a day.
pub const MAX_POSITION_ADL_WAIT_SECS: u64 = 86_400;
/// A non-zero round notional cap is at least 1,000 USDaf (6 decimals), so
/// it cannot hold every round's quota at zero lots.
pub const MIN_MAX_ROUND_NOTIONAL: u64 = 1_000_000_000;

/// `close_order`: work first on the position that hurts health most.
pub const CLOSE_ORDER_WORST_HEALTH: u8 = 0;
/// `close_order`: work first on the largest notional.
pub const CLOSE_ORDER_LARGEST_NOTIONAL: u8 = 1;

/// Stage pause bits (`pause_bits`): each stops only its own stage. The pause
/// key may set them; only the config authority clears them.
pub const PAUSE_REDUCE: u8 = 1 << 0;
pub const PAUSE_SALE_STAGE: u8 = 1 << 1;
pub const PAUSE_INSURANCE: u8 = 1 << 2;
pub const PAUSE_POSITION_ADL: u8 = 1 << 3;
pub const PAUSE_LOSS_ADL: u8 = 1 << 4;
pub const PAUSE_LENDER_LOSS: u8 = 1 << 5;
pub const PAUSE_LOAN_HEALTH: u8 = 1 << 6;
pub const PAUSE_REPAY: u8 = 1 << 7;

/// One liquidatable market. IM and MM are read from the market, never
/// copied here.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct PolicyMarket {
    pub market: Pubkey,
    /// Per-fill liquidation fee; below the market's MM rate.
    pub fee_bps: u16,
    /// Share of the declared book depth one round may take.
    pub depth_share_bps: u16,
    /// Slippage band around the mark; below the MM rate.
    pub slippage_bps: u16,
    /// Allowed mark/safety divergence; below the MM rate.
    pub safety_divergence_bps: u16,
    /// A snapshot is refused once a price it anchored moved this far.
    pub snapshot_price_band_bps: u16,
    pub round_interval_secs: u32,
    pub rounds_before_position_adl: u32,
    /// USDaf atoms per round; 0 = no cap.
    pub max_round_notional: u64,
    /// The independent price this market is checked against; a market
    /// without one is not liquidatable.
    pub safety_feed: Pubkey,
    /// 1: the policy's weekly window and its reopen delay pause this
    /// market's liquidation (a venue that closes at weekends: equities,
    /// ETFs, commodities); 0: it liquidates around the clock (crypto).
    /// Only 0 or 1 (`check_market`).
    pub weekly_window_applies: u8,
}

impl PolicyMarket {
    pub const LEN: usize = 32 + 2 * 5 + 4 * 2 + 8 + 32 + 1;

    /// The weekly window `(start, end)` of `policy` when it applies to this
    /// market, `None` when the market liquidates around the clock.
    pub fn window(&self, policy: &LiquidationPolicy) -> Option<(u32, u32)> {
        (self.weekly_window_applies != 0).then_some((policy.weekly_window_start, policy.weekly_window_end))
    }

    /// The market's liquidation session at `now`: the policy's weekly
    /// window and reopen delay when they apply to it, `Session::Open`
    /// otherwise. Every liquidation step reads the window through this.
    pub fn session(&self, policy: &LiquidationPolicy, now: i64) -> Result<Session> {
        match self.window(policy) {
            Some((start, end)) => weekly_session(now, start, end, policy.reopen_delay_secs),
            None => Ok(Session::Open),
        }
    }
}

/// The settings a `SetGlobal` update writes.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub struct LiquidationGlobalParams {
    pub target_health_bps: u16,
    pub close_order: u8,
    pub event_insurance_share_bps: u16,
    pub weekly_window_start: u32,
    pub weekly_window_end: u32,
    pub reopen_delay_secs: u32,
    pub escape_after_secs: u32,
    pub begin_part2_max_slots: u8,
    pub snapshot_max_age_secs: u32,
    pub repay_from_leftover_on_margin: bool,
    pub max_hold_secs: u32,
    pub default_safety_divergence_bps: u16,
    pub default_snapshot_price_band_bps: u16,
    pub feed_silent_secs: u32,
    pub unsold_lots_before_unsellable: u8,
}

#[account]
pub struct LiquidationPolicy {
    pub version: u8,
    pub bump: u8,
    pub vega_state: Pubkey,
    pub pool: Pubkey,
    /// Every update names the current revision and advances it.
    pub revision: u64,
    pub enabled: bool,
    /// The equity a liquidation restores, in bps of the account's
    /// maintenance requirement: 10,000 (the default) is MM, up to 20,000
    /// adds a buffer, never past IM (`liquidation_target`).
    pub target_health_bps: u16,
    pub close_order: u8,
    pub event_insurance_share_bps: u16,
    /// Seconds from Monday 00:00 UTC; the window wraps the week when start > end.
    pub weekly_window_start: u32,
    pub weekly_window_end: u32,
    pub reopen_delay_secs: u32,
    /// 0 disables the escape.
    pub escape_after_secs: u32,
    pub begin_part2_max_slots: u8,
    pub snapshot_max_age_secs: u32,
    pub pause_bits: u8,
    pub loan_health_enabled: bool,
    pub loan_target: u8,
    pub repay_from_leftover_on_margin: bool,
    pub takeover_enabled: bool,
    /// The longest one hold episode may last, renewals included; once
    /// reached the trader is free until a new snapshot proves it below
    /// maintenance margin again.
    pub max_hold_secs: u32,
    /// A held market with no row is valued against the index of its own
    /// mark feed (it has no independent safety feed), within this
    /// divergence; and its band is this.
    pub default_safety_divergence_bps: u16,
    pub default_snapshot_price_band_bps: u16,
    /// How long a collateral price feed must have been silent before the
    /// liquidation key may record its mint as unsellable
    /// (`mark_collateral_unsellable`, `FeedSilent`).
    pub feed_silent_secs: u32,
    /// How many consecutive liquidation lots of one mint may end their life
    /// (the key's `Expired` cancel) without a single purchase, each with
    /// purchases possible throughout, before the event records the mint as
    /// unsellable (`ExpiredUnsold`), so recovery takes over instead of a new
    /// lot. 1 to `MAX_UNSOLD_LOTS_BEFORE_UNSELLABLE`.
    pub unsold_lots_before_unsellable: u8,
    /// Rows verified for enabling, in row order, at `ready_risk_epoch`. Any
    /// change to the rows or the global settings resets it, and enabling
    /// needs every row verified at the current risk settings, so enabling
    /// itself takes no market accounts whatever the row count.
    pub ready_cursor: u16,
    pub ready_risk_epoch: u64,
    /// The sequence the next liquidation event of this pool takes; the
    /// first is 1 (a cash account's 0 means unlocked). Events of one pool
    /// share its round accounts, whose demand records name them by it.
    pub next_event_seq: u64,
    /// When the sale-stage pause bit (`PAUSE_SALE_STAGE`) was last cleared
    /// (unix seconds); 0 while it never was. The pause blocks every held
    /// buyer, so a held sale's curve starts no earlier than this.
    pub sale_unpaused_ts: i64,
    /// When the reduce-stage pause bit (`PAUSE_REDUCE`) was last cleared
    /// (unix seconds); 0 while it never was. The pause leaves no other
    /// trace, so the next round's open reads this to tell a round the pause
    /// interrupted (not counted as failed) from one that failed.
    pub reduce_unpaused_ts: i64,
    /// At most `MAX_POLICY_MARKETS` rows. A vector, not an array, so it is
    /// deserialized on the heap, not in one SBF stack frame.
    pub markets: Vec<PolicyMarket>,
}

impl LiquidationPolicy {
    pub const LEN: usize = 8 // discriminator
        + 1 + 1 // version, bump
        + 32 + 32 // vega_state, pool
        + 8 // revision
        + 1 // enabled
        + 2 + 1 + 2 // target, close order, insurance share
        + 4 * 4 // window start, end, reopen delay, escape
        + 1 + 4 // begin part-2 slots, snapshot max age
        + 1 + 1 + 1 + 1 + 1 // pause bits, loan health, loan target, repay, takeover
        + 4 + 2 + 2 // max hold, default divergence, default band
        + 4 // feed silent
        + 1 // unsold lots before unsellable
        + 2 + 8 // ready cursor, ready risk epoch
        + 8 // next event sequence
        + 8 // sale-stage pause last cleared
        + 8 // reduce-stage pause last cleared
        + 4 + PolicyMarket::LEN * MAX_POLICY_MARKETS; // markets, at capacity

    /// A new policy: disabled, no markets, the design defaults.
    pub fn new(vega_state: Pubkey, pool: Pubkey, bump: u8) -> Self {
        Self {
            version: LIQUIDATION_POLICY_VERSION,
            bump,
            vega_state,
            pool,
            revision: 0,
            enabled: false,
            target_health_bps: DEFAULT_TARGET_HEALTH_BPS,
            close_order: CLOSE_ORDER_WORST_HEALTH,
            event_insurance_share_bps: 0,
            weekly_window_start: DEFAULT_WEEKLY_WINDOW_START,
            weekly_window_end: DEFAULT_WEEKLY_WINDOW_END,
            reopen_delay_secs: DEFAULT_REOPEN_DELAY_SECS,
            escape_after_secs: DEFAULT_ESCAPE_AFTER_SECS,
            begin_part2_max_slots: DEFAULT_BEGIN_PART2_MAX_SLOTS,
            snapshot_max_age_secs: DEFAULT_SNAPSHOT_MAX_AGE_SECS,
            pause_bits: 0,
            loan_health_enabled: false,
            loan_target: 0,
            repay_from_leftover_on_margin: true,
            takeover_enabled: false,
            max_hold_secs: DEFAULT_MAX_HOLD_SECS,
            default_safety_divergence_bps: DEFAULT_SAFETY_DIVERGENCE_BPS,
            default_snapshot_price_band_bps: DEFAULT_SNAPSHOT_PRICE_BAND_BPS,
            feed_silent_secs: DEFAULT_FEED_SILENT_SECS,
            unsold_lots_before_unsellable: DEFAULT_UNSOLD_LOTS_BEFORE_UNSELLABLE,
            ready_cursor: 0,
            ready_risk_epoch: 0,
            next_event_seq: 1,
            sale_unpaused_ts: 0,
            reduce_unpaused_ts: 0,
            markets: Vec::new(),
        }
    }

    /// Sets the `set` pause bits, then clears the `clear` bits; when that
    /// lifts the sale-stage pause, `sale_unpaused_ts` becomes `now`, and when
    /// it lifts the reduce-stage pause, `reduce_unpaused_ts` does.
    pub fn set_pause_bits(&mut self, set: u8, clear: u8, now: i64) {
        let was = self.pause_bits;
        self.pause_bits = (self.pause_bits | set) & !clear;
        let lifted = was & !self.pause_bits;
        if lifted & PAUSE_SALE_STAGE != 0 {
            self.sale_unpaused_ts = now;
        }
        if lifted & PAUSE_REDUCE != 0 {
            self.reduce_unpaused_ts = now;
        }
    }

    /// The listed rows.
    pub fn rows(&self) -> &[PolicyMarket] {
        &self.markets
    }

    /// The row of `market`, if listed.
    pub fn row(&self, market: &Pubkey) -> Option<&PolicyMarket> {
        self.rows().iter().find(|r| r.market == *market)
    }

    /// The global settings as a `SetGlobal` would write them.
    pub fn global(&self) -> LiquidationGlobalParams {
        LiquidationGlobalParams {
            target_health_bps: self.target_health_bps,
            close_order: self.close_order,
            event_insurance_share_bps: self.event_insurance_share_bps,
            weekly_window_start: self.weekly_window_start,
            weekly_window_end: self.weekly_window_end,
            reopen_delay_secs: self.reopen_delay_secs,
            escape_after_secs: self.escape_after_secs,
            begin_part2_max_slots: self.begin_part2_max_slots,
            snapshot_max_age_secs: self.snapshot_max_age_secs,
            repay_from_leftover_on_margin: self.repay_from_leftover_on_margin,
            max_hold_secs: self.max_hold_secs,
            default_safety_divergence_bps: self.default_safety_divergence_bps,
            default_snapshot_price_band_bps: self.default_snapshot_price_band_bps,
            feed_silent_secs: self.feed_silent_secs,
            unsold_lots_before_unsellable: self.unsold_lots_before_unsellable,
        }
    }

    /// Advances the revision after a change. Checked: a wrapped revision
    /// could let a stale update match again.
    pub fn bump_revision(&mut self) -> Result<()> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))?;
        Ok(())
    }

    /// Writes `row` over the existing row of its market, or appends it.
    pub fn upsert(&mut self, row: PolicyMarket) -> Result<()> {
        if let Some(r) = self.markets.iter_mut().find(|r| r.market == row.market) {
            *r = row;
            return Ok(());
        }
        require!(
            self.markets.len() < MAX_POLICY_MARKETS,
            LiquidationError::PolicyValueInvalid
        );
        self.markets.push(row);
        Ok(())
    }

    /// Removes `market`'s row, keeping the others in order. An enabled
    /// policy keeps at least one row.
    pub fn remove(&mut self, market: &Pubkey) -> Result<()> {
        let i = self
            .markets
            .iter()
            .position(|r| r.market == *market)
            .ok_or_else(|| error!(LiquidationError::MarketNotInPolicy))?;
        require!(
            !(self.enabled && self.markets.len() == 1),
            LiquidationError::PolicyValueInvalid
        );
        self.markets.remove(i);
        Ok(())
    }
}

/// The pool's policy at its canonical address (the caller binds it by
/// seeds), or `None` while it does not exist. An address holding anything
/// but this program's policy refuses.
pub fn read_optional(ai: &AccountInfo) -> Result<Option<Box<LiquidationPolicy>>> {
    if *ai.owner == anchor_lang::system_program::ID && ai.data_is_empty() {
        return Ok(None);
    }
    require!(
        *ai.owner == crate::ID,
        crate::clearing_core::ClearingError::Binding
    );
    Ok(Some(Box::new(LiquidationPolicy::try_deserialize(
        &mut ai.try_borrow_data()?.as_ref(),
    )?)))
}

/// The global bounds, checked against every listed market's round interval
/// (`snapshot_max_age_secs` must not exceed any of them).
pub fn check_global(g: &LiquidationGlobalParams, rows: &[PolicyMarket]) -> Result<()> {
    require!(
        g.weekly_window_start < SECONDS_PER_WEEK && g.weekly_window_end < SECONDS_PER_WEEK,
        LiquidationError::PolicyValueInvalid
    );
    // Both below a week, so this cannot overflow.
    let window =
        (g.weekly_window_end + SECONDS_PER_WEEK - g.weekly_window_start) % SECONDS_PER_WEEK;
    let max_hold = g.snapshot_max_age_secs.saturating_mul(MAX_HOLD_MAX_AGES);
    let ok = (MIN_TARGET_HEALTH_BPS..=MAX_TARGET_HEALTH_BPS).contains(&g.target_health_bps)
        && g.close_order <= CLOSE_ORDER_LARGEST_NOTIONAL
        && g.event_insurance_share_bps <= MAX_BPS
        && g.weekly_window_start < SECONDS_PER_WEEK
        && g.weekly_window_end < SECONDS_PER_WEEK
        && g.weekly_window_start != g.weekly_window_end
        && window <= MAX_WEEKLY_WINDOW_SECS
        && g.reopen_delay_secs <= MAX_REOPEN_DELAY_SECS
        && (g.escape_after_secs == 0
            || (MIN_ESCAPE_AFTER_SECS..=MAX_ESCAPE_AFTER_SECS).contains(&g.escape_after_secs))
        && (1..=MAX_BEGIN_PART2_SLOTS).contains(&g.begin_part2_max_slots)
        && (1..=MAX_SNAPSHOT_MAX_AGE_SECS).contains(&g.snapshot_max_age_secs)
        && (g.snapshot_max_age_secs..=max_hold).contains(&g.max_hold_secs)
        && (1..MAX_BPS).contains(&g.default_safety_divergence_bps)
        && (1..MAX_BPS).contains(&g.default_snapshot_price_band_bps)
        && (MIN_FEED_SILENT_SECS..=MAX_FEED_SILENT_SECS).contains(&g.feed_silent_secs)
        && (1..=MAX_UNSOLD_LOTS_BEFORE_UNSELLABLE).contains(&g.unsold_lots_before_unsellable)
        && rows
            .iter()
            .all(|r| g.snapshot_max_age_secs <= r.round_interval_secs);
    require!(ok, LiquidationError::PolicyValueInvalid);
    Ok(())
}

/// One market row's bounds against its market's maintenance-margin rate
/// and oracle, and the policy's snapshot age.
pub fn check_market(
    row: &PolicyMarket,
    maintenance_bps: u16,
    market_oracle: &Pubkey,
    market_staleness_secs: i64,
    snapshot_max_age_secs: u32,
) -> Result<()> {
    let below_mm = |bps: u16| bps > 0 && bps < maintenance_bps;
    let adl_wait = u64::from(row.rounds_before_position_adl)
        .checked_mul(u64::from(row.round_interval_secs))
        .unwrap_or(u64::MAX);
    let ok = maintenance_bps > 0
        && maintenance_bps <= MAX_BPS
        && row.market != Pubkey::default()
        && row.fee_bps < maintenance_bps
        && (1..=MAX_BPS).contains(&row.depth_share_bps)
        && below_mm(row.slippage_bps)
        && below_mm(row.safety_divergence_bps)
        && row.snapshot_price_band_bps > 0
        && row.snapshot_price_band_bps <= maintenance_bps
        && row.round_interval_secs >= snapshot_max_age_secs
        && i64::from(snapshot_max_age_secs) <= market_staleness_secs
        && row.round_interval_secs <= MAX_ROUND_INTERVAL_SECS
        && row.rounds_before_position_adl > 0
        && adl_wait <= MAX_POSITION_ADL_WAIT_SECS
        && (row.max_round_notional == 0 || row.max_round_notional >= MIN_MAX_ROUND_NOTIONAL)
        && row.safety_feed != Pubkey::default()
        && row.safety_feed != *market_oracle
        && row.safety_feed != row.market
        && row.weekly_window_applies <= 1;
    require!(ok, LiquidationError::PolicyValueInvalid);
    Ok(())
}

#[cfg(test)]
mod tests;
