//! Pure liquidation maths: the health target, the shared per-market round
//! (quota, fair share, close and failure streak), the close size, the price
//! bound, the ADL ranking, the repayment from leftover USDaf, the collateral
//! sale target and fees, the per-fill fee, the weekly session window and the
//! insurance budget.
//!
//! Units, as in the clearing path:
//! - quantity: base atoms (base / 10^6), unsigned sizes;
//! - price: USD micro-units per base unit, so `quantity × price` is cash;
//! - cash, equity, margin and P&L: cash units (USD / 10^12);
//! - USDaf amounts (debt, budgets, fees, sale targets): atoms (USD / 10^6),
//!   `CASH_PER_ATOM` cash units each;
//! - notional caps: quote micro-units (USD / 10^6).
//!
//! Rounding is always against the liquidated trader or against protocol risk,
//! and each function states its direction. Arithmetic is checked: a result
//! that does not fit is `VegaError::MathOverflow`, never a wrapped value.
//! These functions take values, not accounts; the instructions read and
//! validate the accounts and prices before calling them.
use std::cmp::Ordering;

use anchor_lang::prelude::*;
use vega_liquidity::state::LotKind;

use crate::errors::{CreditLineError, LiquidationError, MarketRulesError, VegaError};
use crate::math::copy::{mul_div_ceil, mul_div_floor};
use crate::state::config::{COLLATERAL_RECOGNITION_LINE_CAPPED, COLLATERAL_RECOGNITION_OFF};
use crate::state::MAX_BPS;

/// Cash units per USDaf atom.
pub const CASH_PER_ATOM: u128 = 1_000_000;
/// Base atoms per base unit: `notional (quote micro-units) × this / price` is a quantity.
pub const BASE_ATOMS_PER_UNIT: u128 = 1_000_000;
/// Fixed-point scale of the ADL score `U / equity`.
pub const ADL_SCORE_SCALE: u128 = 1_000_000_000_000;
/// `carried_budget` value meaning no budget is carried.
pub const CARRIED_BUDGET_NONE: u64 = u64::MAX;
/// Seconds in a week: the weekly window's period.
pub const SECONDS_PER_WEEK: u32 = 604_800;
/// The longest reopen delay a policy may set: one day.
pub const MAX_REOPEN_DELAY_SECS: u32 = 86_400;
/// Friday 21:00 UTC, in seconds from Monday 00:00 UTC: the earlier of the two
/// Friday 5 PM ET closes (EDT), so the window covers both DST regimes.
pub const DEFAULT_WEEKLY_WINDOW_START: u32 = 4 * 86_400 + 21 * 3_600;
/// Sunday 23:00 UTC: the later of the two Sunday 6 PM ET opens (EST).
pub const DEFAULT_WEEKLY_WINDOW_END: u32 = 6 * 86_400 + 23 * 3_600;
/// Five minutes of live prices after a reopen before liquidation resumes.
pub const DEFAULT_REOPEN_DELAY_SECS: u32 = 300;

const BPS: u128 = MAX_BPS as u128;
/// The Unix epoch (1970-01-01) was a Thursday: three days after a Monday.
const EPOCH_AFTER_MONDAY_SECS: i64 = 3 * 86_400;
/// Cash units the close-size estimate adds to the shortfall, so the one-unit
/// roundings of the fee (up) and of the freed requirement (down) cannot leave
/// the estimate short of the target.
#[cfg(test)]
const CLOSE_ROUNDING_SLACK: u128 = 2;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

fn require_lot(lot: u64) -> Result<()> {
    require!(lot > 0, MarketRulesError::InvalidMarketRules);
    Ok(())
}

fn require_bps(bps: u16) -> Result<()> {
    require!(bps <= MAX_BPS, LiquidationError::PolicyValueInvalid);
    Ok(())
}

/// `q` rounded down to whole lots.
pub fn lots_floor(q: u64, lot: u64) -> Result<u64> {
    require_lot(lot)?;
    Ok(q - q % lot)
}

/// The side the liquidated trader holds in a market. A long victim closes
/// by selling into the bids, a short victim by buying from the asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VictimSide {
    Long,
    Short,
}

// ── Health target ──

/// The lowest `target_health_bps`: the target is exactly maintenance margin.
pub const MIN_TARGET_HEALTH_BPS: u16 = 10_000;
/// The highest `target_health_bps`: a buffer of up to the maintenance
/// requirement again (the target never passes IM whatever the setting).
pub const MAX_TARGET_HEALTH_BPS: u16 = 20_000;

/// The equity the event reduces to:
/// `min(ceil(MM × target_bps / 10,000), IM)`. A liquidation restores the
/// account to maintenance margin, not initial margin: 10,000 bps (the
/// default) is MM exactly, a value above it adds a buffer so the account is
/// not liquidatable again on the next small move, and IM caps it, so no
/// setting closes more than restoring initial margin would. Rounded up,
/// against the victim. `mm` and `im` are the account's margin requirements
/// in cash units.
pub fn liquidation_target(mm: u128, im: u128, target_bps: u16) -> Result<u128> {
    require!(
        (MIN_TARGET_HEALTH_BPS..=MAX_TARGET_HEALTH_BPS).contains(&target_bps),
        LiquidationError::PolicyValueInvalid
    );
    require!(im >= mm, LiquidationError::MarginInputsInvalid);
    // The 256-bit product never overflows; a result above u128 is above IM.
    let buffered = mul_div_ceil(mm, u128::from(target_bps), BPS).unwrap_or(u128::MAX);
    Ok(buffered.min(im))
}

// ── Shared round: quota, fair share, close ──

/// One market side's round quota:
/// `lots_floor(min(open_remaining, floor(depth × share / 10,000), floor(cap × 10^6 / mark)))`,
/// with `max_round_notional` 0 meaning no notional cap. Every step rounds
/// down: a smaller quota takes less of the book.
pub fn side_quota(
    open_remaining: u64,
    declared_depth: u64,
    depth_share_bps: u16,
    max_round_notional: u64,
    mark: u64,
    lot: u64,
) -> Result<u64> {
    require_lot(lot)?;
    require!(mark > 0, LiquidationError::PriceInvalid);
    require!(
        (1..=MAX_BPS).contains(&depth_share_bps),
        LiquidationError::PolicyValueInvalid
    );
    // Below 2^64 × 2^14: fits u128.
    let share = u128::from(declared_depth) * u128::from(depth_share_bps) / BPS;
    let mut quota = u128::from(open_remaining).min(share);
    if max_round_notional > 0 {
        // Below 2^64 × 2^20.
        let cap = u128::from(max_round_notional) * BASE_ATOMS_PER_UNIT / u128::from(mark);
        quota = quota.min(cap);
    }
    // At most `open_remaining`, so it fits u64.
    let quota = u64::try_from(quota).map_err(|_| overflow())?;
    lots_floor(quota, lot)
}

#[cfg(test)]
/// One event in a side's fair-share split. This and the functions below
/// (`fair_part` to `fair_shares`) are the reference split, compiled for tests
/// only: on chain `allocate_fair_shares` computes the same split in place
/// over the round account, and a property test holds the two equal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FairEvent {
    pub trader_account: Pubkey,
    /// The slot the event began: older events come first for leftover lots.
    pub start_slot: u64,
    /// Consecutive rounds the event was active and got no fair-phase lot
    /// (`next_rounds_waited`): the longest-waiting come first.
    pub rounds_waited: u8,
    /// The event's `remaining` on this side when the round opened.
    pub remaining_at_round_start: u64,
    /// The event joined after the round opened: no fair share this round.
    pub joined_after_open: bool,
}

#[cfg(test)]
impl FairEvent {
    /// Active in this round's fair phase: counted at the open, something left.
    pub fn active(&self) -> bool {
        !self.joined_after_open && self.remaining_at_round_start > 0
    }

    /// Priority for leftover lots: `a < b` means `a` comes first: the most
    /// `rounds_waited`, then the oldest `start_slot`, then the lower key.
    pub fn priority_cmp(&self, other: &Self) -> Ordering {
        other
            .rounds_waited
            .cmp(&self.rounds_waited)
            .then(self.start_slot.cmp(&other.start_slot))
            .then(self.trader_account.cmp(&other.trader_account))
    }
}

#[cfg(test)]
/// Every event's fair share of a side's round quota, in the input order,
/// with which active events got nothing (to move up next round).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FairShares {
    pub shares: Vec<u64>,
    pub starved: Vec<bool>,
}

#[cfg(test)]
/// One event's pro-rata part of the quota:
/// `lots_floor(floor(quota × remaining / total_demand))`. Rounded down twice,
/// so the parts never sum above the quota and splitting a demand into
/// several events never raises their total part (`Σ floor ≤ floor Σ`).
pub fn fair_part(quota: u64, lot: u64, total_demand: u128, remaining: u64) -> Result<u64> {
    require_lot(lot)?;
    require!(
        u128::from(remaining) <= total_demand,
        VegaError::InvalidAccount
    );
    if remaining == 0 {
        return Ok(0);
    }
    let part = mul_div_floor(u128::from(quota), u128::from(remaining), total_demand)
        .ok_or_else(overflow)?;
    // At most `quota`, since remaining ≤ total demand.
    lots_floor(u64::try_from(part).map_err(|_| overflow())?, lot)
}

#[cfg(test)]
/// The whole lots the parts leave: `floor((quota − Σ parts) / lot)`. With
/// the quota a whole number of lots, it is fewer than the number of active
/// events, and at least one whenever some active event's part is 0.
pub fn fair_leftover_lots(quota: u64, lot: u64, parts_total: u128) -> Result<u64> {
    require_lot(lot)?;
    let left = u128::from(quota)
        .checked_sub(parts_total)
        .ok_or_else(|| error!(VegaError::InvalidAccount))?;
    u64::try_from(left / u128::from(lot)).map_err(|_| overflow())
}

#[cfg(test)]
/// The state a chunked allocation carries between chunks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FairAllocation {
    /// Leftover lots still to give, one each, in priority order.
    pub leftover_lots: u64,
    /// Active demand seen so far; must end equal to the side's total.
    pub demand_seen: u128,
    /// Σ `fair_part` from the first pass, which sized `leftover_lots`.
    pub parts_total: u128,
    /// Σ `fair_part` given so far; never above `parts_total`, and equal to
    /// it at the finish, so the shares can never sum above the quota.
    pub parts_seen: u128,
    /// The last active event allocated, to hold the chunks to priority order.
    pub last: Option<FairEvent>,
}

#[cfg(test)]
impl FairAllocation {
    /// The state for the second pass, after the first summed every active
    /// event's `fair_part` into `parts_total`.
    pub fn start(quota: u64, lot: u64, parts_total: u128) -> Result<Self> {
        Ok(Self {
            leftover_lots: fair_leftover_lots(quota, lot, parts_total)?,
            demand_seen: 0,
            parts_total,
            parts_seen: 0,
            last: None,
        })
    }

    /// Refuses (`InvalidAccount`) an allocation that did not see the side's
    /// whole demand, or whose pro-rata parts differ from the first pass's
    /// total (a misused pass could otherwise size the leftover lots wrongly).
    pub fn finish(&self, total_demand: u128) -> Result<()> {
        require!(
            self.demand_seen == total_demand && self.parts_seen == self.parts_total,
            VegaError::InvalidAccount
        );
        Ok(())
    }
}

#[cfg(test)]
/// The fair shares of one chunk of a side's events, given in priority order
/// (`FairEvent::priority_cmp`; inactive events may be anywhere and get 0):
/// each active event gets `fair_part`, plus one leftover lot while
/// `state.leftover_lots` lasts. Calling it over consecutive chunks in
/// priority order gives exactly the result of one call over the whole side.
/// Refused (`InvalidAccount`): active events out of priority order or listed
/// twice, more demand than `total_demand`, or more pro-rata parts than the
/// first pass counted.
pub fn fair_shares_chunk(
    quota: u64,
    lot: u64,
    total_demand: u128,
    events: &[FairEvent],
    state: &mut FairAllocation,
) -> Result<FairShares> {
    require_lot(lot)?;
    let mut shares = vec![0u64; events.len()];
    let mut starved = vec![false; events.len()];
    for (i, e) in events.iter().enumerate() {
        if !e.active() {
            continue;
        }
        if let Some(last) = &state.last {
            require!(
                last.priority_cmp(e) == Ordering::Less,
                VegaError::InvalidAccount
            );
        }
        state.last = Some(*e);
        state.demand_seen = state
            .demand_seen
            .checked_add(u128::from(e.remaining_at_round_start))
            .ok_or_else(overflow)?;
        require!(state.demand_seen <= total_demand, VegaError::InvalidAccount);
        let mut share = fair_part(quota, lot, total_demand, e.remaining_at_round_start)?;
        state.parts_seen = state
            .parts_seen
            .checked_add(u128::from(share))
            .ok_or_else(overflow)?;
        // Parts above the first pass's total would let the shares pass the quota.
        require!(
            state.parts_seen <= state.parts_total,
            VegaError::InvalidAccount
        );
        if state.leftover_lots > 0 {
            share = share.checked_add(lot).ok_or_else(overflow)?;
            state.leftover_lots -= 1;
        }
        shares[i] = share;
        starved[i] = share == 0;
    }
    Ok(FairShares { shares, starved })
}

#[cfg(test)]
/// Splits a side's round quota between its events for the first half of the
/// round, pro rata by size (`remaining_at_round_start`), so the shares never
/// sum above the quota and splitting a demand into many accounts gains no
/// pro-rata part. The whole lots the flooring leaves go one each by priority:
/// the longest `rounds_waited`, then the oldest, then the lower key.
///
/// Starvation bound: while the quota is at least one lot (and a whole number
/// of lots), a round with a starved event has at least one leftover lot, and
/// the starved keep their order while each served event drops to the back,
/// so an active event waits at most `n − 1` consecutive rounds for a lot
/// (`n` = active events on the side), whatever its size. `rounds_waited`
/// saturates at `u8::MAX` (255); a side holds at most 128 events (the round
/// account's demand table), so the bound (≤ 127) never reaches it, and the
/// saturation only keeps a misbehaving keeper's backlog from ever stalling
/// the allocation.
///
/// An inactive event (joined after the open, or nothing left) gets 0 and is
/// not starved. The result does not depend on the input order; a trader
/// account listed twice is refused (`InvalidAccount`). This is the one-call
/// form of the two passes `fair_part` / `FairAllocation::start` /
/// `fair_shares_chunk`.
pub fn fair_shares(quota: u64, lot: u64, events: &[FairEvent]) -> Result<FairShares> {
    require_lot(lot)?;
    let mut keys: Vec<Pubkey> = events.iter().map(|e| e.trader_account).collect();
    keys.sort();
    require!(
        keys.windows(2).all(|w| w[0] != w[1]),
        VegaError::InvalidAccount
    );
    let mut order: Vec<usize> = (0..events.len()).filter(|&i| events[i].active()).collect();
    order.sort_by(|&a, &b| events[a].priority_cmp(&events[b]));
    let sorted: Vec<FairEvent> = order.iter().map(|&i| events[i]).collect();
    let total_demand: u128 = sorted
        .iter()
        .map(|e| u128::from(e.remaining_at_round_start))
        .sum();
    let mut parts_total = 0u128;
    for e in &sorted {
        parts_total = parts_total
            .checked_add(u128::from(fair_part(
                quota,
                lot,
                total_demand,
                e.remaining_at_round_start,
            )?))
            .ok_or_else(overflow)?;
    }
    let mut state = FairAllocation::start(quota, lot, parts_total)?;
    let chunk = fair_shares_chunk(quota, lot, total_demand, &sorted, &mut state)?;
    state.finish(total_demand)?;
    let mut out = FairShares {
        shares: vec![0u64; events.len()],
        starved: vec![false; events.len()],
    };
    for (k, &i) in order.iter().enumerate() {
        out.shares[i] = chunk.shares[k];
        out.starved[i] = chunk.starved[k];
    }
    Ok(out)
}

/// An event's `rounds_waited` after a round: one more when it was starved,
/// saturating at `u8::MAX` (an error here could stall liquidation); 0 when
/// it received any share or was not active.
pub fn next_rounds_waited(rounds_waited: u8, starved: bool) -> Result<u8> {
    if !starved {
        return Ok(0);
    }
    Ok(rounds_waited.saturating_add(1))
}

/// Whether `now` is in the round's fair phase, its first half:
/// `now < started + floor((ends − started) / 2)`. Rounded down: the fair
/// phase is never longer than half the round.
pub fn in_fair_phase(now: i64, round_started_ts: i64, round_ends_ts: i64) -> Result<bool> {
    let length = round_ends_ts
        .checked_sub(round_started_ts)
        .ok_or_else(overflow)?;
    require!(length > 0, LiquidationError::PolicyValueInvalid);
    let fair_end = round_started_ts
        .checked_add(length / 2)
        .ok_or_else(overflow)?;
    Ok(now < fair_end)
}

/// Admits `quantity` more of one event's fills in the fair phase: refused
/// (`FairShareExceeded`) once the event's fills this round would pass its
/// fair share. Outside the fair phase only the round quota applies.
pub fn check_fair_share(
    fair_phase: bool,
    fair: u64,
    event_filled_this_round: u64,
    quantity: u64,
) -> Result<()> {
    if !fair_phase {
        return Ok(());
    }
    let after = event_filled_this_round
        .checked_add(quantity)
        .ok_or_else(overflow)?;
    require!(after <= fair, LiquidationError::FairShareExceeded);
    Ok(())
}

/// The side's `filled_q` after a liquidation fill of `quantity`: refused when
/// `quantity` is 0 (`ZeroAmount`) or the side would pass its quota
/// (`QuotaExceeded`).
pub fn admit_round_fill(filled: u64, quota: u64, quantity: u64) -> Result<u64> {
    require!(quantity > 0, LiquidationError::ZeroAmount);
    let after = filled.checked_add(quantity).ok_or_else(overflow)?;
    require!(after <= quota, LiquidationError::QuotaExceeded);
    Ok(after)
}

/// A market side's run of failed rounds. `fail_streak` 0 means no streak;
/// the start fields are then 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SideStreak {
    pub fail_streak: u32,
    pub streak_start_seq: u64,
    pub streak_start_ts: i64,
}

/// Closes round `round_seq` (opened at `round_started_ts`) on one side.
/// - quota below one lot: neutral, the streak is unchanged;
/// - any fill (`filled > 0`): progress, the streak ends, even if the quota
///   was not used up or one event got nothing (a thin book that still takes
///   part of the size is not a failed book);
/// - no fill (`filled == 0`): failure, the streak grows, starting at this
///   round if none.
///
/// `filled > quota` cannot happen through `admit_round_fill`; it is refused
/// (`QuotaExceeded`) rather than read as either outcome.
pub fn close_round_side(
    streak: SideStreak,
    quota: u64,
    filled: u64,
    lot: u64,
    round_seq: u64,
    round_started_ts: i64,
) -> Result<SideStreak> {
    require_lot(lot)?;
    require!(filled <= quota, LiquidationError::QuotaExceeded);
    if quota < lot {
        return Ok(streak);
    }
    if filled > 0 {
        return Ok(SideStreak::default());
    }
    let fail_streak = streak.fail_streak.checked_add(1).ok_or_else(overflow)?;
    if streak.fail_streak == 0 {
        return Ok(SideStreak {
            fail_streak,
            streak_start_seq: round_seq,
            streak_start_ts: round_started_ts,
        });
    }
    Ok(SideStreak {
        fail_streak,
        ..streak
    })
}

/// The round sequence after opening a round with these side quotas: a round
/// with less than one lot of quota on both sides is not counted.
pub fn next_round_seq(round_seq: u64, quotas: [u64; 2], lot: u64) -> Result<u64> {
    require_lot(lot)?;
    if quotas.iter().all(|q| *q < lot) {
        return Ok(round_seq);
    }
    round_seq.checked_add(1).ok_or_else(overflow)
}

/// The failed rounds of the side's current streak that an event has seen:
/// the streak's rounds after the round the event joined in (it may have
/// joined mid-round), up to the last closed round `round_seq − 1`, and never
/// more than the streak's own count (a neutral round inside the window is not
/// a failure). 0 when there is no streak.
pub fn failed_seen(round_seq: u64, streak: SideStreak, joined_round_seq: u64) -> Result<u64> {
    if streak.fail_streak == 0 || round_seq == 0 {
        return Ok(0);
    }
    let last = round_seq - 1;
    let first = streak
        .streak_start_seq
        .max(joined_round_seq.saturating_add(1));
    if first > last {
        return Ok(0);
    }
    Ok((last - first + 1).min(u64::from(streak.fail_streak)))
}

/// Whether position ADL is due on a side for an event: the streak is at
/// least `N` rounds and `N × round_interval_secs` old, and the event saw at
/// least `N` of its failures (`N = rounds_before_position_adl`).
pub fn position_adl_due(
    streak: SideStreak,
    failed_seen: u64,
    rounds_before_position_adl: u32,
    round_interval_secs: u32,
    now: i64,
) -> Result<bool> {
    require!(
        rounds_before_position_adl > 0 && round_interval_secs > 0,
        LiquidationError::PolicyValueInvalid
    );
    if streak.fail_streak < rounds_before_position_adl
        || failed_seen < u64::from(rounds_before_position_adl)
    {
        return Ok(false);
    }
    let floor = i64::from(rounds_before_position_adl)
        .checked_mul(i64::from(round_interval_secs))
        .ok_or_else(overflow)?;
    let elapsed = now
        .checked_sub(streak.streak_start_ts)
        .ok_or_else(overflow)?;
    Ok(elapsed >= floor)
}

// ── Price bound ──

/// The price at which closing `quantity` brings the victim's equity
/// (`equity`, every position at `mark`) to 0: `mark − equity / quantity` for a
/// long, `mark + equity / quantity` for a short. Rounded against the victim:
/// up for a long, down for a short. May be ≤ 0 or above any u64 price.
pub fn bankruptcy_price(side: VictimSide, equity: i128, mark: u64, quantity: u64) -> Result<i128> {
    require!(mark > 0, LiquidationError::PriceInvalid);
    require!(quantity > 0, LiquidationError::ZeroAmount);
    // floor(equity / quantity) for both: ceil(mark − x) = mark − floor(x).
    let per_unit = equity.div_euclid(i128::from(quantity));
    let mark = i128::from(mark);
    match side {
        VictimSide::Long => mark.checked_sub(per_unit),
        VictimSide::Short => mark.checked_add(per_unit),
    }
    .ok_or_else(overflow)
}

/// The equity a fill's bankruptcy price starts from: the victim's equity
/// (cash units) with the bad debt the event's earlier fills already reserved
/// past bankruptcy (`reserved`, USDaf atoms) added back. That bad debt is
/// already in the equity (the earlier fills realized it), and the allowance
/// already takes it off the budget, so a fill reserves only the bad debt it
/// adds; from the equity alone each fill would reserve the earlier bad debt
/// again.
pub fn equity_before_reservations(equity: i128, reserved: u64) -> Result<i128> {
    i128::from(reserved)
        .checked_mul(CASH_PER_ATOM as i128)
        .and_then(|r| equity.checked_add(r))
        .ok_or_else(overflow)
}

/// The insurance allowance per base atom of a close of `quantity`, in price
/// units: `floor((budget − spent − reserved) × 10^6 / quantity)`, 0 when
/// nothing of the budget is left. Rounded down: less room past bankruptcy.
pub fn insurance_allowance(budget: u64, spent: u64, reserved: u64, quantity: u64) -> Result<u128> {
    require!(quantity > 0, LiquidationError::ZeroAmount);
    let used = u128::from(spent) + u128::from(reserved);
    let left = u128::from(budget).saturating_sub(used);
    // Below 2^64 × 2^20.
    Ok(left * CASH_PER_ATOM / u128::from(quantity))
}

/// The slippage limit of the band around `mark`: `ceil(mark × (10,000 − s) / 10,000)`
/// for a long victim (lowest sell price), `floor(mark × (10,000 + s) / 10,000)`
/// for a short (highest buy price). Rounded inward: the band is never wider
/// than the setting.
pub fn slippage_bound(side: VictimSide, mark: u64, slippage_bps: u16) -> Result<u128> {
    require!(mark > 0, LiquidationError::PriceInvalid);
    require!(slippage_bps < MAX_BPS, LiquidationError::PolicyValueInvalid);
    let mark = u128::from(mark);
    let s = u128::from(slippage_bps);
    match side {
        VictimSide::Long => mul_div_ceil(mark, BPS - s, BPS),
        VictimSide::Short => mul_div_floor(mark, BPS + s, BPS),
    }
    .ok_or_else(overflow)
}

/// The worst admissible fill price: for a long victim (sell),
/// `max(slippage bound, Pbk − allowance)`; for a short (buy),
/// `min(slippage bound, Pbk + allowance)`. A long's `Pbk − allowance` ≤ 0
/// leaves the slippage bound. `None` means no price is admissible: a short
/// whose `Pbk + allowance` ≤ 0 (until the allowance grows or position ADL
/// applies). Fills are checked with `check_price_bound`, never by comparing
/// with a raw bound.
pub fn price_bound(
    side: VictimSide,
    mark: u64,
    slippage_bps: u16,
    bankruptcy: i128,
    allowance: u128,
) -> Result<Option<u128>> {
    let slip = slippage_bound(side, mark, slippage_bps)?;
    // An allowance past i128 is unbounded room past bankruptcy.
    let allowance = i128::try_from(allowance).ok();
    match side {
        VictimSide::Long => {
            let floor = allowance.and_then(|a| bankruptcy.checked_sub(a));
            Ok(Some(match floor {
                Some(p) if p > 0 => slip.max(p.unsigned_abs()),
                _ => slip,
            }))
        }
        VictimSide::Short => {
            let ceiling = allowance.and_then(|a| bankruptcy.checked_add(a));
            Ok(match ceiling {
                Some(p) if p > 0 => Some(slip.min(p.unsigned_abs())),
                Some(_) => None,
                None => Some(slip),
            })
        }
    }
}

/// Admits a fill price against the bound: a long victim's price must be at
/// least the bound, a short's at most it, and every price above 0. No
/// admissible price (`None`), a price outside the bound, or a price of 0 is
/// refused (`PriceBound`).
pub fn check_price_bound(side: VictimSide, price: u64, bound: Option<u128>) -> Result<()> {
    let Some(bound) = bound else {
        return err!(LiquidationError::PriceBound);
    };
    let price = u128::from(price);
    let inside = price > 0
        && match side {
            VictimSide::Long => price >= bound,
            VictimSide::Short => price <= bound,
        };
    require!(inside, LiquidationError::PriceBound);
    Ok(())
}

/// The insurance reserved by a fill past the bankruptcy price:
/// `ceil(max(0, Pbk − price) × quantity / 10^6)` atoms for a long
/// (`price − Pbk` for a short). Rounded up: the reservation never falls short.
pub fn reservation_past_bankruptcy(
    side: VictimSide,
    bankruptcy: i128,
    price: u64,
    quantity: u64,
) -> Result<u64> {
    let price = i128::from(price);
    let gap = match side {
        VictimSide::Long => bankruptcy.checked_sub(price),
        VictimSide::Short => price.checked_sub(bankruptcy),
    }
    .ok_or_else(overflow)?;
    if gap <= 0 {
        return Ok(0);
    }
    let cash = gap
        .unsigned_abs()
        .checked_mul(u128::from(quantity))
        .ok_or_else(overflow)?;
    u64::try_from(cash.div_ceil(CASH_PER_ATOM)).map_err(|_| overflow())
}

// ── Close size ──

/// What a close in one market needs to size itself against the target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CloseToTarget {
    pub side: VictimSide,
    /// The victim's size in the market, base atoms.
    pub position: u64,
    pub lot: u64,
    /// What the event may still fill this round: the least of the side's
    /// quota left, its fair share left and its `remaining`.
    pub quota_left: u64,
    pub mark: u64,
    /// The worst admissible fill price (`price_bound`).
    pub worst_price: u64,
    /// The account's equity now, cash units.
    pub equity: i128,
    /// The account's target now (`liquidation_target`), cash units.
    pub target: u128,
    pub mm_bps: u16,
    pub im_bps: u16,
    pub target_bps: u16,
    pub fee_bps: u16,
}

#[cfg(test)]
impl CloseToTarget {
    /// The market's target rate as a numerator over 10^8, as
    /// `liquidation_target` sets it: `min(mm_bps × target_bps, im_bps × 10,000)`.
    fn rate(&self) -> Result<u128> {
        require!(
            (MIN_TARGET_HEALTH_BPS..=MAX_TARGET_HEALTH_BPS).contains(&self.target_bps),
            LiquidationError::PolicyValueInvalid
        );
        require_bps(self.fee_bps)?;
        require!(
            self.im_bps >= self.mm_bps,
            LiquidationError::MarginInputsInvalid
        );
        Ok((u128::from(self.mm_bps) * u128::from(self.target_bps)).min(u128::from(self.im_bps) * BPS))
    }

    /// Per-atom price loss against the mark at the worst price (0 when the
    /// worst price is not adverse).
    fn adverse(&self) -> u128 {
        let (mark, worst) = (u128::from(self.mark), u128::from(self.worst_price));
        match self.side {
            VictimSide::Long => mark.saturating_sub(worst),
            VictimSide::Short => worst.saturating_sub(mark),
        }
    }
}

/// The model the close size is computed on, for closing `quantity` at the
/// worst price: equity falls by the adverse price move and the fee (fee
/// rounded up), and the target falls by the market's freed requirement
/// (rounded down). Both roundings are against the victim. Returns
/// `(equity_after, target_after)` in cash units.
#[cfg(test)]
pub fn close_outcome(c: &CloseToTarget, quantity: u64) -> Result<(i128, i128)> {
    let rate = c.rate()?;
    let q = u128::from(quantity);
    let price_loss = c.adverse().checked_mul(q).ok_or_else(overflow)?;
    let notional = q * u128::from(c.worst_price);
    let fee = mul_div_ceil(notional, u128::from(c.fee_bps), BPS).ok_or_else(overflow)?;
    let freed = mul_div_floor(q * u128::from(c.mark), rate, BPS * BPS).ok_or_else(overflow)?;
    let as_i = |v: u128| i128::try_from(v).map_err(|_| overflow());
    let equity_after = c
        .equity
        .checked_sub(as_i(price_loss)?)
        .and_then(|e| e.checked_sub(as_i(fee).ok()?))
        .ok_or_else(overflow)?;
    let target_after = as_i(c.target)?
        .checked_sub(as_i(freed)?)
        .ok_or_else(overflow)?;
    Ok((equity_after, target_after))
}

/// The whole-lot quantity to close in this market so the account reaches its
/// target, on the `close_outcome` model at the worst admissible price. 0 when
/// equity is already at or above the target. When a close cannot help (the
/// freed requirement per atom does not exceed the price loss and fee) or the
/// need is larger than allowed, it is the whole-lot position or `quota_left`,
/// whichever is smaller. Rounded up to lots, plus a two-cash-unit slack for
/// the model's roundings: against the victim, never short of the target.
///
/// This sizes the keeper's request; the fill instruction rechecks health
/// after every fill with the shared reader, which is authoritative.
#[cfg(test)]
pub fn close_quantity_to_target(c: &CloseToTarget) -> Result<u64> {
    require_lot(c.lot)?;
    require!(
        c.mark > 0 && c.worst_price > 0,
        LiquidationError::PriceInvalid
    );
    let rate = c.rate()?;
    let cap = lots_floor(c.position, c.lot)?.min(lots_floor(c.quota_left, c.lot)?);
    let target = i128::try_from(c.target).map_err(|_| overflow())?;
    let shortfall = target.checked_sub(c.equity).ok_or_else(overflow)?;
    if shortfall <= 0 {
        return Ok(0);
    }
    // Benefit per atom over 10^8: freed requirement less price loss and fee.
    // Each term is below 2^64 × 2^27.
    let freed = u128::from(c.mark) * rate;
    let cost = c.adverse() * BPS * BPS + u128::from(c.worst_price) * u128::from(c.fee_bps) * BPS;
    if freed <= cost {
        return Ok(cap);
    }
    let benefit = freed - cost;
    let need = shortfall
        .unsigned_abs()
        .checked_add(CLOSE_ROUNDING_SLACK)
        .and_then(|s| mul_div_ceil(s, BPS * BPS, benefit));
    let need_lots = need.and_then(|n| n.div_ceil(u128::from(c.lot)).checked_mul(u128::from(c.lot)));
    Ok(match need_lots {
        Some(n) if n < u128::from(cap) => u64::try_from(n).map_err(|_| overflow())?,
        _ => cap,
    })
}

// ── ADL ranking ──

/// The ADL score `U / equity` in `ADL_SCORE_SCALE` fixed point, rounded down;
/// `None` (ineligible) when `U ≤ 0` or `equity ≤ 0`. A ratio past `u128` is
/// saturated: that account still ranks first, and ties go to the key.
pub fn adl_score(unrealized_profit: i128, equity: i128) -> Result<Option<u128>> {
    if unrealized_profit <= 0 || equity <= 0 {
        return Ok(None);
    }
    Ok(Some(
        mul_div_floor(
            unrealized_profit.unsigned_abs(),
            ADL_SCORE_SCALE,
            equity.unsigned_abs(),
        )
        .unwrap_or(u128::MAX),
    ))
}

/// An ADL candidate's place in the ranking. The order is total: a higher
/// score ranks first, and equal scores go to the lower trader-account key.
/// `a < b` means `a` is taken before `b`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdlRank {
    pub score: u128,
    pub trader_account: Pubkey,
}

impl Ord for AdlRank {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .score
            .cmp(&self.score)
            .then_with(|| self.trader_account.cmp(&other.trader_account))
    }
}

impl PartialOrd for AdlRank {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Refuses (`AdlOrder`) a candidate that does not rank strictly after the
/// last one taken in the same market and event: going back up the ranking,
/// and the same (score, key) again, are both refused.
pub fn check_adl_order(last: Option<AdlRank>, next: AdlRank) -> Result<()> {
    if let Some(last) = last {
        require!(next > last, LiquidationError::AdlOrder);
    }
    Ok(())
}

/// Exact units (USD / 10^18) per cash unit, and per USDaf atom.
const EXACT_PER_CASH: i128 = 1_000_000;
const EXACT_PER_ATOM: u128 = CASH_PER_ATOM * 1_000_000;

/// A position's unrealized profit at `mark`, exact units:
/// `(quantity × mark − basis) × 10^6` less the funding it owes since its
/// entry index (`quantity × (index − entry_index)`, already exact), as the
/// shared health reader values a leg. Exact (no rounding). Negative for a
/// loss.
pub fn position_upnl(quantity: i128, basis: i128, mark: u64, index: i128, entry_index: i128) -> Result<i128> {
    let funding = index
        .checked_sub(entry_index)
        .and_then(|d| quantity.checked_mul(d))
        .ok_or_else(overflow)?;
    quantity
        .checked_mul(i128::from(mark))
        .and_then(|v| v.checked_sub(basis))
        .and_then(|v| v.checked_mul(EXACT_PER_CASH))
        .and_then(|v| v.checked_sub(funding))
        .ok_or_else(overflow)
}

/// Exact equity `equity_exact` with a leg of `quantity` moved from `anchor`
/// to `mark`: the leg's profit change `quantity × (mark − anchor)` in exact
/// units.
pub fn equity_with_leg_at(equity_exact: i128, quantity: i128, mark: u64, anchor: u64) -> Result<i128> {
    i128::from(mark)
        .checked_sub(i128::from(anchor))
        .and_then(|d| d.checked_mul(quantity))
        .and_then(|d| d.checked_mul(EXACT_PER_CASH))
        .and_then(|d| equity_exact.checked_add(d))
        .ok_or_else(overflow)
}

/// Whole USDaf atoms in a non-negative exact amount, rounded down (0 for
/// none or a negative amount): what may be taken never exceeds it.
pub fn atoms_floor(exact: i128) -> Result<u64> {
    if exact <= 0 {
        return Ok(0);
    }
    u64::try_from(exact.unsigned_abs() / EXACT_PER_ATOM).map_err(|_| overflow())
}

/// The most loss ADL may take from a winner, whole atoms rounded down: its
/// profit in the market (`upnl`, exact), and no more than keeps its equity
/// (`equity`, exact) at or above its maintenance margin (`mm`, exact) as the
/// caller valued them. A winner read whole has every leg at its current
/// mark, so the levy never takes it below maintenance. A winner read through
/// its health snapshot (its whole read does not fit one transaction) has
/// only the levied leg moved to the current mark: its other legs and `mm`
/// are as the snapshot's part 1 valued them, the snapshot being fresh (the
/// account unchanged since, within the policy's maximum age and the hour).
/// The levy then keeps the winner at or above maintenance at those values;
/// a move of its other markets since part 1 is not seen.
pub fn loss_adl_cap(upnl: i128, equity: i128, mm: u128) -> Result<u64> {
    let mm = i128::try_from(mm).map_err(|_| overflow())?;
    let headroom = equity.checked_sub(mm).ok_or_else(overflow)?;
    Ok(atoms_floor(upnl)?.min(atoms_floor(headroom)?))
}

/// The basis change that lowers a position's unrealized profit by `amount`
/// atoms: its entry moves toward the mark. `quantity × mark − basis` falls by
/// exactly the shift for a long and a short alike, and the basis is kept in
/// cash units, so the take is exact: no rounding, nothing against the winner
/// beyond `amount`.
pub fn loss_adl_basis_shift(amount: u64) -> Result<i128> {
    i128::from(amount)
        .checked_mul(i128::try_from(CASH_PER_ATOM).map_err(|_| overflow())?)
        .ok_or_else(overflow)
}

/// The loss ADL taken that leaves a position going from `old` to `new`
/// (signed sizes) with `taken` recorded on it: a reduction takes its share
/// `taken × closed / old`, rounded down (the rest stays with the remaining
/// size); a full close or a flip takes all of it; an increase, no change or
/// nothing recorded takes nothing.
pub fn adl_taken_released(taken: u64, old: i128, new: i128) -> Result<u64> {
    if taken == 0 {
        return Ok(0);
    }
    if new == 0 || old == 0 || new.signum() != old.signum() {
        return Ok(taken);
    }
    let (o, n) = (old.unsigned_abs(), new.unsigned_abs());
    if n >= o {
        return Ok(0);
    }
    let share = mul_div_floor(u128::from(taken), o - n, o).ok_or_else(overflow)?;
    u64::try_from(share).map_err(|_| overflow())
}

// ── Repayment from leftover USDaf ──

/// The cash kept back from repayment, cash units: the unrealized loss at the
/// mark plus the target while positions are open, nothing when flat.
pub fn kept_cash(unrealized_pnl: i128, target: u128, flat: bool) -> Result<u128> {
    if flat {
        return Ok(0);
    }
    let loss = if unrealized_pnl < 0 {
        unrealized_pnl.unsigned_abs()
    } else {
        0
    };
    loss.checked_add(target).ok_or_else(overflow)
}

/// Repayable cash in atoms: `floor(max(0, cash − pending_loss − kept) / 10^6)`.
/// Rounded down. Queued gain and locked proceeds are not cash and are never
/// passed in.
pub fn repayable_atoms(cash: i128, pending_loss: u128, kept: u128) -> Result<u128> {
    if cash <= 0 {
        return Ok(0);
    }
    // Saturating subtraction is the max(0, ·) itself.
    let free = cash
        .unsigned_abs()
        .saturating_sub(pending_loss)
        .saturating_sub(kept);
    Ok(free / CASH_PER_ATOM)
}

/// Inputs of the repayment from leftover USDaf.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RepayInputs {
    /// Fee, interest and principal owed, atoms, interest rounded up.
    pub debt: u128,
    /// `repayable_atoms`.
    pub repayable: u128,
    /// `max(0, debt − H)`, atoms.
    pub deficit: u128,
    /// Equity now, cash units.
    pub equity: i128,
    /// The target now, cash units.
    pub target: u128,
    /// `ProtocolConfig.collateral_recognition`.
    pub recognition: u8,
}

/// The repayment `min(debt, repayable, headroom)`, atoms, rounded down.
/// Headroom: with recognition off, unbounded (cash and debt fall together,
/// equity is unchanged); line-capped, `deficit + floor(max(0, equity − target) / 10^6)`
/// (repaying the deficit leaves equity unchanged, each further atom lowers it
/// by one), so the account never ends below its target.
pub fn liquidation_repay(r: &RepayInputs) -> Result<u64> {
    let headroom = match r.recognition {
        COLLATERAL_RECOGNITION_OFF => u128::MAX,
        COLLATERAL_RECOGNITION_LINE_CAPPED => {
            let above = if r.equity > 0 {
                r.equity.unsigned_abs().saturating_sub(r.target) / CASH_PER_ATOM
            } else {
                0
            };
            r.deficit.checked_add(above).ok_or_else(overflow)?
        }
        _ => return err!(CreditLineError::InvalidCreditLineSettings),
    };
    u64::try_from(r.debt.min(r.repayable).min(headroom)).map_err(|_| overflow())
}

// ── Collateral sale target and fees ──

/// A forced lot's target and its two seller-side fees, atoms.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SaleTarget {
    pub target: u64,
    pub liquidation_fee: u64,
    pub auction_fee: u64,
}

/// `target = base + liquidation fee + auction fee`, `base = pending_loss + deficit`,
/// each fee `ceil(base × bps / 10,000)` (rounded up, against the trader). A
/// voluntary lot pays no fee. Debt within the borrow limit is never in `base`.
pub fn sale_target(
    pending_loss: u64,
    deficit: u64,
    sale_liquidation_fee_bps: u16,
    auction_fee_bps: u16,
    kind: LotKind,
) -> Result<SaleTarget> {
    require_bps(sale_liquidation_fee_bps)?;
    require_bps(auction_fee_bps)?;
    let base = u128::from(pending_loss) + u128::from(deficit);
    let fee = |bps: u16| -> Result<u128> {
        if kind == LotKind::Voluntary {
            return Ok(0);
        }
        mul_div_ceil(base, u128::from(bps), BPS).ok_or_else(overflow)
    };
    let (liquidation_fee, auction_fee) = (fee(sale_liquidation_fee_bps)?, fee(auction_fee_bps)?);
    // Each fee is at most the base: below 2^67.
    let target = base + liquidation_fee + auction_fee;
    let to_u64 = |v: u128| u64::try_from(v).map_err(|_| overflow());
    Ok(SaleTarget {
        target: to_u64(target)?,
        liquidation_fee: to_u64(liquidation_fee)?,
        auction_fee: to_u64(auction_fee)?,
    })
}

// ── Per-fill fee ──

/// One liquidation fill's fee, atoms. `charged + waived == nominal`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FillFee {
    pub nominal: u64,
    pub charged: u64,
    pub waived: u64,
}

/// The per-fill liquidation fee: nominal `ceil(quantity × price × fee_bps / 10,000)`
/// (rounded up, against the victim), charged up to the victim's equity after
/// the fill's loss (`floor(max(0, equity) / 10^6)`, rounded down: the fee
/// never creates bad debt), the rest waived.
pub fn liquidation_fill_fee(
    quantity: u64,
    price: u64,
    fee_bps: u16,
    equity_after_loss: i128,
) -> Result<FillFee> {
    require_bps(fee_bps)?;
    let notional = u128::from(quantity) * u128::from(price);
    let nominal =
        mul_div_ceil(notional, u128::from(fee_bps), BPS * CASH_PER_ATOM).ok_or_else(overflow)?;
    let nominal = u64::try_from(nominal).map_err(|_| overflow())?;
    let cap = if equity_after_loss > 0 {
        equity_after_loss.unsigned_abs() / CASH_PER_ATOM
    } else {
        0
    };
    let charged = u64::try_from(u128::from(nominal).min(cap)).map_err(|_| overflow())?;
    Ok(FillFee {
        nominal,
        charged,
        waived: nominal - charged,
    })
}

// ── Insurance and the loss waterfall ──

/// The event's insurance budget, atoms: `floor(balance × min(share, max_share) / 10,000)`,
/// then at most a carried budget (`CARRIED_BUDGET_NONE` = none). Rounded down.
pub fn event_budget(
    balance: u64,
    policy_share_bps: u16,
    fund_max_share_bps: u16,
    carried_budget: u64,
) -> Result<u64> {
    require_bps(policy_share_bps)?;
    require_bps(fund_max_share_bps)?;
    let share = policy_share_bps.min(fund_max_share_bps);
    // At most `balance`.
    let budget =
        u64::try_from(u128::from(balance) * u128::from(share) / BPS).map_err(|_| overflow())?;
    Ok(if carried_budget == CARRIED_BUDGET_NONE {
        budget
    } else {
        budget.min(carried_budget)
    })
}

/// What each source can cover of a realized loss, atoms, in the order the
/// event applies them (the trader's USDaf has already absorbed its part).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LossSources {
    pub own_gain: u64,
    pub line: u64,
    pub sale: u64,
    pub insurance: u64,
    pub loss_adl: u64,
}

/// How a loss was covered. The parts and the residual sum to the loss.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LossCover {
    pub own_gain: u64,
    pub line: u64,
    pub sale: u64,
    pub insurance: u64,
    pub loss_adl: u64,
    pub residual: u64,
}

/// Covers `loss` from the sources in order: own queued gain, the credit
/// line, the collateral sale, insurance, loss ADL; what is left is the
/// residual. A later source is used only once every earlier one is spent.
#[cfg(test)]
pub fn cover_loss_in_order(loss: u64, s: LossSources) -> Result<LossCover> {
    let mut left = loss;
    let mut take = |available: u64| {
        let t = left.min(available);
        left -= t;
        t
    };
    let own_gain = take(s.own_gain);
    let line = take(s.line);
    let sale = take(s.sale);
    let insurance = take(s.insurance);
    let loss_adl = take(s.loss_adl);
    Ok(LossCover {
        own_gain,
        line,
        sale,
        insurance,
        loss_adl,
        residual: left,
    })
}

// ── Weekly session window ──

/// Where `now` falls against the weekly liquidation window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Session {
    Open,
    /// Inside the window: no begin, round, fill, position ADL or sale start.
    Window,
    /// After the window, before the reopen delay has passed.
    ReopenDelay,
}

/// Seconds since the last Monday 00:00 UTC. Euclidean, so a `now` before the
/// Unix epoch works.
pub fn seconds_into_week(now: i64) -> Result<u32> {
    let week = i64::from(SECONDS_PER_WEEK);
    let t = (now.rem_euclid(week) + EPOCH_AFTER_MONDAY_SECS) % week;
    u32::try_from(t).map_err(|_| overflow())
}

/// The session at `now` for a window `[start, end)` in seconds from Monday
/// 00:00 UTC (wrapping the week when `start > end`) and a reopen delay after
/// its end. Refused (`PolicyValueInvalid`) for an empty or out-of-week window
/// or a delay above a day.
pub fn weekly_session(now: i64, start: u32, end: u32, reopen_delay: u32) -> Result<Session> {
    require!(
        start < SECONDS_PER_WEEK
            && end < SECONDS_PER_WEEK
            && start != end
            && reopen_delay <= MAX_REOPEN_DELAY_SECS,
        LiquidationError::PolicyValueInvalid
    );
    let t = seconds_into_week(now)?;
    let inside = if start < end {
        (start..end).contains(&t)
    } else {
        t >= start || t < end
    };
    if inside {
        return Ok(Session::Window);
    }
    let since_end = (t + SECONDS_PER_WEEK - end) % SECONDS_PER_WEEK;
    Ok(if since_end < reopen_delay {
        Session::ReopenDelay
    } else {
        Session::Open
    })
}

/// Whether any second of `[from, to)` is not `Session::Open` for the window
/// `[start, end)` and its reopen delay: the closed stretch is
/// `[start, start + window + reopen_delay)` each week. Refused like
/// `weekly_session` for an invalid window. An empty range is never closed.
pub fn session_closed_between(from: i64, to: i64, start: u32, end: u32, reopen_delay: u32) -> Result<bool> {
    // Validates the window and the delay exactly as the live check does.
    weekly_session(from, start, end, reopen_delay)?;
    if to <= from {
        return Ok(false);
    }
    let week = i64::from(SECONDS_PER_WEEK);
    let length = to.checked_sub(from).ok_or_else(overflow)?;
    if length >= week {
        return Ok(true);
    }
    let window = i64::from((end + SECONDS_PER_WEEK - start) % SECONDS_PER_WEEK);
    let closed = window + i64::from(reopen_delay);
    let f = i64::from(seconds_into_week(from)?);
    // The range is [f, f + length) in week seconds, below two weeks; the
    // closed stretches that can meet it start a week before, in or after
    // this week's.
    Ok((-1..=1).any(|k| {
        let cs = i64::from(start) + k * week;
        cs < f + length && f < cs + closed
    }))
}

// ── Holds over a round ──

/// `LiquidationRoundVoided::reason`: the round's prices could not be used.
pub const VOID_PRICE: u8 = 0;
/// The global pause.
pub const VOID_GLOBAL_PAUSE: u8 = 1;
/// The policy's reduce-stage pause (`PAUSE_REDUCE`).
pub const VOID_REDUCE_PAUSE: u8 = 2;
/// The market halted, or inside the reopen delay after a status change.
pub const VOID_MARKET_STATUS: u8 = 3;
/// The weekly window or its reopen delay (a row the window applies to).
pub const VOID_SESSION: u8 = 4;

/// What the state shows about the holds since a round opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoundHolds {
    pub round_started_ts: i64,
    pub round_ends_ts: i64,
    /// When the global pause was last lifted (0 never).
    pub global_unpaused_ts: i64,
    /// When the reduce-stage pause was last lifted (0 never).
    pub reduce_unpaused_ts: i64,
    /// The market's last status change and the policy's reopen delay.
    pub status_changed_ts: i64,
    pub reopen_delay_secs: u32,
    /// The weekly window (start, end) when it applies to the market's row.
    pub window: Option<(u32, u32)>,
}

/// The first hold that overlapped the round `[round_started_ts,
/// round_ends_ts)`, read from state, or `None`. A round opens only while no
/// hold is on, so a pause lifted after the round started, or a status
/// change whose reopen delay ended after it started, began inside the round
/// or later; state keeps only the last lift, so one that began only after
/// the round's end reads as overlapping too: it voids at most that one
/// round, which delays position ADL and never brings it forward. The weekly
/// window is clock maths and exact.
pub fn round_hold(h: &RoundHolds) -> Result<Option<u8>> {
    if h.global_unpaused_ts > h.round_started_ts {
        return Ok(Some(VOID_GLOBAL_PAUSE));
    }
    if h.reduce_unpaused_ts > h.round_started_ts {
        return Ok(Some(VOID_REDUCE_PAUSE));
    }
    let reopened = h
        .status_changed_ts
        .checked_add(i64::from(h.reopen_delay_secs))
        .ok_or_else(overflow)?;
    if reopened > h.round_started_ts {
        return Ok(Some(VOID_MARKET_STATUS));
    }
    if let Some((start, end)) = h.window {
        if session_closed_between(h.round_started_ts, h.round_ends_ts, start, end, h.reopen_delay_secs)? {
            return Ok(Some(VOID_SESSION));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests;
