//! What every step of an open liquidation event shares: loading the event
//! bound to the trader's lock, reading equity from the event's snapshot
//! (refusing one that is incomplete, expired or taken under other settings),
//! the live pending loss, and taking the event's demand off its markets'
//! rounds.
use crate::{
    clearing::BASE_SCALE,
    errors::{LiquidationError, VegaError},
    instructions::debt::debt_margin::atoms_to_cash,
    instructions::settlement::clearing_funding_isolated as compartments,
    math::clearing_funding::FundingCashState,
    math::health_snapshot::{adjusted_equity, interest_bound, SnapshotCounters},
    state::{
        config::ProtocolConfig,
        funding::{FundingCash, CashPool},
        liquidation_event_address, liquidation_round_address, with_round, EventTotals, LiquidationEvent,
        LiquidationPolicy, PerpMarket, LIQUIDATION_EVENT_VERSION, NO_DEMAND_SLOT,
        SNAPSHOT_COMPLETE,
    },
};
use anchor_lang::prelude::*;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

/// Seconds in a UTC hour: funding settles on hour boundaries, so a snapshot
/// expires at the next one.
const SECONDS_PER_HOUR: i64 = 3_600;

/// Accounts per market whose demand a step removes: its `PerpMarket` (for
/// the lot) and its round (writable).
pub const DEMAND_REMOVAL_ACCOUNTS: usize = 2;

/// The trader's open event: the canonical program-owned account at the
/// trader's event address, of this pool, whose sequence is the cash
/// account's lock. Anything else (no lock, a closed or another event) is
/// `EventMismatch`.
pub(crate) fn load_event(
    ai: &AccountInfo,
    trader: &Pubkey,
    pool: &Pubkey,
    cash: &FundingCash,
) -> Result<Box<LiquidationEvent>> {
    let (key, _) = liquidation_event_address(trader);
    require!(
        ai.key() == key && *ai.owner == crate::ID && !ai.data_is_empty(),
        LiquidationError::EventMismatch
    );
    let event = Box::new(LiquidationEvent::try_deserialize(
        &mut ai.try_borrow_data()?.as_ref(),
    )?);
    require!(
        event.version == LIQUIDATION_EVENT_VERSION
            && event.trader_account == *trader
            && event.pool == *pool
            && cash.liquidation_event_seq != 0
            && event.event_seq == cash.liquidation_event_seq,
        LiquidationError::EventMismatch
    );
    Ok(event)
}

/// Writes the event back in place.
pub(crate) fn store_event(ai: &AccountInfo, event: &LiquidationEvent) -> Result<()> {
    let mut out = ai.try_borrow_mut_data()?;
    let mut w: &mut [u8] = &mut out[..];
    event.try_serialize(&mut w)
}

/// The event snapshot's equity now (exact units) with the per-fill
/// liquidation fee accrued and not yet collected taken off: that fee is
/// owed from the account's cash at the finish, so every check against MM or
/// the target counts it (against the trader). Refuses as
/// `fresh_equity_gross` does.
pub(crate) fn fresh_equity(
    event: &LiquidationEvent,
    config: &ProtocolConfig,
    pool: &CashPool,
    policy: &LiquidationPolicy,
    cash: &FundingCash,
    now: i64,
    rate: u64,
) -> Result<i128> {
    fresh_equity_gross(event, config, pool, policy, cash, now, rate)?
        .checked_sub(uncollected_fee_exact(&event.totals)?)
        .ok_or_else(overflow)
}

/// The accrued per-fill liquidation fee, exact units. None of it is
/// collected before the event ends: the finish collects it.
pub(crate) fn uncollected_fee_exact(totals: &EventTotals) -> Result<i128> {
    i128::try_from(atoms_to_cash(totals.fees_accrued)?)
        .ok()
        .and_then(|c| c.checked_mul(BASE_SCALE))
        .ok_or_else(overflow)
}

/// The event snapshot's equity now (exact units), without the accrued fee:
/// for a step that rebases the snapshot's own equity, which must not hold
/// the fee twice. Refuses a snapshot that is incomplete
/// (`SnapshotIncomplete`), taken under other risk settings or funding
/// publications (`SnapshotSettingsChanged`), or older than the account's
/// last worsening change, the max age or the current UTC hour
/// (`SnapshotExpired`). Credits and the debit since the snapshot's marks
/// are added and the interest bound since its accrual time charged, as at
/// begin.
pub(crate) fn fresh_equity_gross(
    event: &LiquidationEvent,
    config: &ProtocolConfig,
    pool: &CashPool,
    policy: &LiquidationPolicy,
    cash: &FundingCash,
    now: i64,
    rate: u64,
) -> Result<i128> {
    snapshot_equity(&event.snapshot, config, pool, policy, cash, now, rate)
}

/// Equity now (exact units) from any complete snapshot of the account whose
/// cash account is `cash`, refused and adjusted as `fresh_equity_gross`
/// describes: the event's own snapshot, or the `HealthSnapshot` of an ADL
/// counterparty or winner. The shares the snapshot valued at its own rate
/// are valued at `rate`, the instruction's (`rate_adjustment`, against the
/// trader).
pub(crate) fn snapshot_equity(
    d: &crate::state::SnapshotData,
    config: &ProtocolConfig,
    pool: &CashPool,
    policy: &LiquidationPolicy,
    cash: &FundingCash,
    now: i64,
    rate: u64,
) -> Result<i128> {
    require!(
        d.parts_done == SNAPSHOT_COMPLETE,
        LiquidationError::SnapshotIncomplete
    );
    require!(
        config.risk_epoch == d.risk_epoch_at
            && pool.funding_publications == d.funding_publications_at,
        LiquidationError::SnapshotSettingsChanged
    );
    let age = now.checked_sub(d.part1_ts).ok_or_else(overflow)?;
    let same_hour =
        d.part1_ts.div_euclid(SECONDS_PER_HOUR) == now.div_euclid(SECONDS_PER_HOUR);
    require!(
        cash.health_seq == d.health_seq_at
            && age >= 0
            && age <= i64::from(policy.snapshot_max_age_secs)
            && same_hour,
        LiquidationError::SnapshotExpired
    );
    let at = SnapshotCounters {
        quote_credit: d.quote_credit_at,
        collateral_credit: d.collateral_credit_at,
        quote_debit: d.quote_debit_at,
    };
    let totals = SnapshotCounters {
        quote_credit: cash.quote_credit_total,
        collateral_credit: cash.collateral_credit_total,
        quote_debit: cash.quote_debit_total,
    };
    let owed = d
        .debt
        .checked_add(atoms_to_cash(d.reserved)?)
        .ok_or_else(overflow)?;
    let elapsed = now.checked_sub(d.accrual_ts).ok_or_else(overflow)?;
    adjusted_equity(d.equity, at, totals, owed, elapsed)?
        .checked_add(crate::math::health_snapshot::rate_adjustment(
            d.shares_at,
            d.rate_at,
            rate,
        )?)
        .ok_or_else(overflow)
}

/// The rate of a path that does not take the settlement rate yet: the
/// snapshot's own, so its equity is not adjusted. Every caller is a path
/// still to convert (the sales, the cover and the loan repayment).
pub(crate) fn unconverted_snapshot_rate(d: &crate::state::SnapshotData) -> u64 {
    d.rate_at
}

/// What the line owes now by the event's snapshot (cash units): the
/// snapshot's debt plus the bound on interest since its accrual time on the
/// debt and the reservation, rounded up (against the trader).
pub(crate) fn snapshot_debt_now(event: &LiquidationEvent, now: i64) -> Result<u128> {
    let d = &event.snapshot;
    let elapsed = now.checked_sub(d.accrual_ts).ok_or_else(overflow)?;
    let owed = d
        .debt
        .checked_add(atoms_to_cash(d.reserved)?)
        .ok_or_else(overflow)?;
    d.debt
        .checked_add(interest_bound(owed, elapsed)?)
        .ok_or_else(overflow)
}

/// No account is passed twice (`Dependencies`), except the rent payers of
/// the event's lots: the last `lot_accounts` remaining accounts are (lot,
/// rent payer) pairs, and each rent payer may also be the event's payer or
/// another lot's, since vega-liquidity's close binds it to the payer its lot
/// recorded.
pub(crate) fn require_distinct_but_rent_payers(
    named: &[AccountInfo],
    remaining: &[AccountInfo],
    lot_accounts: usize,
) -> Result<()> {
    let first_lot = remaining.len().saturating_sub(lot_accounts);
    let keys: Vec<Pubkey> = named
        .iter()
        .map(|x| x.key())
        .chain(
            remaining
                .iter()
                .enumerate()
                .filter(|(i, _)| *i < first_lot || (i - first_lot) % 2 == 0)
                .map(|(_, x)| x.key()),
        )
        .collect();
    for (i, k) in keys.iter().enumerate() {
        require!(
            !keys[..i].contains(k),
            crate::clearing_core::ClearingError::Dependencies
        );
    }
    Ok(())
}

/// The part of a pending loss (atoms) that the collateral recovered for the
/// event does not back: losses rank before the loan, so the recovered value
/// backs the loss first. Insurance pays, loss ADL takes and the stage exits
/// wait only for this part; the backed part stays on the trader's cash for
/// the recovered collateral's claim [ours, pending owner].
pub(crate) fn unbacked_loss(pending_loss: u64, recovered_value: u64) -> u64 {
    pending_loss - pending_loss.min(recovered_value)
}

/// Exact units (USD / 10^18) per USDaf atom.
fn atom_exact() -> Result<i128> {
    BASE_SCALE.checked_mul(BASE_SCALE).ok_or_else(overflow)
}

/// Exact units as cash units (USD / 10^12), rounded down.
fn exact_to_cash_floor(v: i128) -> i128 {
    v.div_euclid(BASE_SCALE)
}

/// Exact units as cash units, rounded up.
fn exact_to_cash_ceil(v: u128) -> Result<u128> {
    Ok(v.div_ceil(u128::try_from(BASE_SCALE).map_err(|_| overflow())?))
}

/// What a leftover-cash repayment of the loan would pay now, and its parts
/// (USDaf atoms). See `quote_repay`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RepayQuote {
    /// `min(debt, repayable, headroom)`, rounded down.
    pub pay: u64,
    /// Whole atoms of cash left after the pending loss, locked proceeds and
    /// the kept cash.
    pub repayable: u64,
    /// The cash kept back: the unrealized loss and the target while
    /// positions are open, 0 when flat (rounded up).
    pub kept: u64,
    /// The debt above the counted haircut credit H (all of it when
    /// collateral does not count).
    pub deficit: u64,
    /// The recognition mode the headroom used: off when collateral does
    /// not count for margin (repaying then leaves equity unchanged).
    pub recognition: u8,
}

/// The inputs of a leftover-cash repayment, read by the caller.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RepayRead<'a> {
    pub snapshot: &'a crate::state::SnapshotData,
    /// The event snapshot's equity now (fee counted), exact units.
    pub equity: i128,
    /// The target now, exact units.
    pub target: u128,
    /// Live cross cash, exact units; a pending loss is negative cash.
    pub cash: i128,
    /// USDaf atoms of cash held back for a sale's repayment
    /// (`FundingCollateral::proceeds_locked_total`).
    pub locked: u64,
    /// What the line owes, USDaf atoms.
    pub debt: u64,
    /// `ProtocolConfig.collateral_recognition` in force.
    pub recognition: u8,
}

/// The leftover-cash repayment (§1.7a): `pay = min(debt, repayable,
/// headroom)` through `math::liquidation`. Repayable is live cross cash less
/// the pending loss (negative cash pays nothing), the locked proceeds and the
/// kept cash, whole atoms; queued gain is not cash and never counts. Kept is
/// `max(0, −Σ cross uPnL) + target` while the snapshot lists an open
/// position, 0 when flat. Conversions to cash units round toward a smaller
/// repayment: cash and equity down, kept, target and H up, so the account
/// never ends below its target.
pub(crate) fn quote_repay(r: &RepayRead) -> Result<RepayQuote> {
    use crate::math::liquidation::{kept_cash, liquidation_repay, repayable_atoms, RepayInputs};
    use crate::state::config::COLLATERAL_RECOGNITION_OFF;
    let d = r.snapshot;
    let flat = d.markets.iter().all(|m| m.quantity == 0);
    let upnl = d
        .markets
        .iter()
        .filter(|m| m.cross)
        .try_fold(0i128, |acc, m| acc.checked_add(m.upnl))
        .ok_or_else(overflow)?;
    let locked = i128::from(r.locked)
        .checked_mul(atom_exact()?)
        .ok_or_else(overflow)?;
    let free = r.cash.checked_sub(locked).ok_or_else(overflow)?;
    let target = exact_to_cash_ceil(r.target)?;
    let kept = kept_cash(exact_to_cash_floor(upnl), target, flat)?;
    let repayable = repayable_atoms(exact_to_cash_floor(free), 0, kept)?;
    let to_u64 = |v: u128| u64::try_from(v).map_err(|_| overflow());
    // Collateral not counted for margin: no recognition to lose, so a
    // repayment moves cash and debt together and equity is unchanged.
    let recognition = if d.collateral_counts {
        r.recognition
    } else {
        COLLATERAL_RECOGNITION_OFF
    };
    let h_atoms = if d.collateral_counts {
        to_u64(d.collateral_h.div_ceil(crate::math::liquidation::CASH_PER_ATOM))?
    } else {
        0
    };
    // max(0, debt − H): a loan within H has no deficit.
    let deficit = if r.debt > h_atoms { r.debt - h_atoms } else { 0 };
    let pay = liquidation_repay(&RepayInputs {
        debt: u128::from(r.debt),
        repayable,
        deficit: u128::from(deficit),
        equity: exact_to_cash_floor(r.equity),
        target,
        recognition,
    })?;
    Ok(RepayQuote {
        pay,
        repayable: to_u64(repayable)?,
        kept: to_u64(kept.div_ceil(crate::math::liquidation::CASH_PER_ATOM))?,
        deficit,
        recognition,
    })
}

/// Whether the leftover-cash repayment applies to this event: always for a
/// loan-health event, for a margin event only with the policy's setting.
pub(crate) fn repay_enabled(event: &LiquidationEvent, policy: &LiquidationPolicy) -> bool {
    event.trigger == crate::state::LiquidationTrigger::LoanHealth
        || policy.repay_from_leftover_on_margin
}

/// The live cross cash, exact units, shares at par: for the paths that do
/// not take the settlement rate yet (`rate_paths::live_cash_exact`).
pub(crate) fn par_live_cash_exact(cash: &FundingCash) -> Result<i128> {
    compartments::exact(FundingCashState {
        cash_numerator: cash.par_balance()?,
        remainder: cash.carry,
    })
}

/// The event snapshot after a leftover-cash repayment of `pay` atoms,
/// rebased as begin rebases it: equity is `gross` (the snapshot's equity
/// now without the accrued fee: credits and the debit since the marks
/// folded in, the interest bound since `accrual_ts` charged), less what
/// the repayment took from recognized collateral (with line-capped
/// recognition, every atom beyond the deficit); the counters are marked at
/// `totals`, `accrual_ts` is `now`, the debt is the line's live debt after
/// (`debt_after` atoms), principal and reservation are the record's, and
/// `cash_at` falls by `pay`.
#[cfg(any(feature = "borrow-auction", test))]
#[allow(clippy::too_many_arguments)]
pub(crate) fn rebase_after_repay(
    d: &mut crate::state::SnapshotData,
    gross: i128,
    totals: SnapshotCounters,
    now: i64,
    quote: &RepayQuote,
    debt_after: u64,
    principal_after: u64,
    reserved_after: u64,
) -> Result<()> {
    use crate::state::config::COLLATERAL_RECOGNITION_LINE_CAPPED;
    // Every atom paid beyond the deficit takes one off recognized collateral.
    let drop_atoms = if quote.recognition == COLLATERAL_RECOGNITION_LINE_CAPPED && quote.pay > quote.deficit {
        quote.pay - quote.deficit
    } else {
        0
    };
    let drop_exact = i128::from(drop_atoms)
        .checked_mul(atom_exact()?)
        .ok_or_else(overflow)?;
    let pay_exact = i128::from(quote.pay)
        .checked_mul(atom_exact()?)
        .ok_or_else(overflow)?;
    d.equity = gross.checked_sub(drop_exact).ok_or_else(overflow)?;
    // Equity is charged the whole drop above; the recognized amount cannot
    // fall below 0, so at most what is recognized leaves it (equity is then
    // understated, against the trader, never overstated).
    let drop_cash = atoms_to_cash(drop_atoms)?;
    d.recognized_collateral -= d.recognized_collateral.min(drop_cash);
    d.quote_credit_at = totals.quote_credit;
    d.collateral_credit_at = totals.collateral_credit;
    d.quote_debit_at = totals.quote_debit;
    d.accrual_ts = now;
    d.debt = atoms_to_cash(debt_after)?;
    d.principal = principal_after;
    d.reserved = reserved_after;
    d.cash_at = d.cash_at.checked_sub(pay_exact).ok_or_else(overflow)?;
    Ok(())
}

/// The credit counters of `cash` now.
#[cfg(feature = "borrow-auction")]
pub(crate) fn counters_now(cash: &FundingCash) -> SnapshotCounters {
    SnapshotCounters {
        quote_credit: cash.quote_credit_total,
        collateral_credit: cash.collateral_credit_total,
        quote_debit: cash.quote_debit_total,
    }
}

/// Whether every position the snapshot lists is closed, leaving out the
/// markets the escape released: a released position stays open and live,
/// but the event no longer waits for it to close.
pub(crate) fn snapshot_flat(event: &LiquidationEvent) -> bool {
    event.snapshot.markets.iter().all(|m| {
        m.quantity == 0
            || event
                .markets
                .iter()
                .any(|e| e.market == m.market && e.released)
    })
}

/// The junior liquidation fee an account owes once its event ends: what it
/// owed before plus the event's per-fill fee not collected. The finish
/// collects what free cash allows of it and leaves the rest owed; the
/// escape (`CloseStranded`) leaves all of it owed; neither forgives any.
pub(crate) fn fee_due_after_event(
    owed: u64,
    totals: &crate::state::liquidation_event::EventTotals,
) -> Result<u64> {
    owed.checked_add(totals.fees_accrued).ok_or_else(overflow)
}

/// Whether a market the escape released still holds a position the
/// snapshot lists. `snapshot_flat` leaves such a leg out so the event can
/// finish, but the leg is the trader's own and may still be worth something
/// once its prices return: insurance and loss ADL never pay a loss while it
/// is open.
pub(crate) fn released_leg_open(event: &LiquidationEvent) -> bool {
    event.snapshot.markets.iter().any(|m| {
        m.quantity != 0
            && event
                .markets
                .iter()
                .any(|e| e.market == m.market && e.released)
    })
}

/// Takes the event's demand off every market round it still counts on.
/// `accounts` holds, for each such market in the event's market order, its
/// `PerpMarket` and its round account (writable); a missing or extra pair is
/// `DemandAccountsIncomplete`, a substituted market or round
/// `RoundAccountMismatch`. Each side's quota follows the fall inside an open
/// round, so leaving never makes a round look failed. Returns how many
/// markets it left.
pub(crate) fn remove_all_demand(
    event: &mut LiquidationEvent,
    accounts: &[AccountInfo],
    now: i64,
) -> Result<u8> {
    let counted = event.markets.iter().filter(|m| m.demand_counted).count();
    require!(
        accounts.len() == DEMAND_REMOVAL_ACCOUNTS * counted,
        LiquidationError::DemandAccountsIncomplete
    );
    let pool = event.pool;
    let event_seq = event.event_seq;
    let mut pairs = accounts.chunks_exact(DEMAND_REMOVAL_ACCOUNTS);
    let mut left = 0u8;
    for entry in event.markets.iter_mut().filter(|m| m.demand_counted) {
        let pair = pairs
            .next()
            .ok_or_else(|| error!(LiquidationError::DemandAccountsIncomplete))?;
        remove_market_demand(entry, &pool, event_seq, &pair[0], &pair[1], now)?;
        left = left.checked_add(1).ok_or_else(overflow)?;
    }
    Ok(left)
}

/// Takes one market's counted demand off its round: `market_ai` is the
/// entry's `PerpMarket` (read-only, for the lot) and `round_ai` its round
/// (writable); a substituted one is `RoundAccountMismatch`. The side's
/// quota follows the fall, as in `remove_all_demand`.
pub(crate) fn remove_market_demand(
    entry: &mut crate::state::EventMarket,
    pool: &Pubkey,
    event_seq: u64,
    market_ai: &AccountInfo,
    round_ai: &AccountInfo,
    now: i64,
) -> Result<()> {
    require!(
        market_ai.key() == entry.market && *market_ai.owner == crate::ID && !market_ai.is_writable,
        LiquidationError::RoundAccountMismatch
    );
    let lot =
        PerpMarket::try_deserialize(&mut market_ai.try_borrow_data()?.as_ref())?.min_order_size;
    let (round_key, _) = liquidation_round_address(pool, &entry.market);
    require!(
        round_ai.key() == round_key && round_ai.is_writable,
        LiquidationError::RoundAccountMismatch
    );
    with_round(round_ai, |round| {
        require!(
            round.pool == *pool && round.perp_market == entry.market,
            LiquidationError::RoundAccountMismatch
        );
        let side = usize::from(entry.side);
        round.sides.get_mut(side).ok_or_else(overflow)?.remove(
            entry.demand_slot,
            event_seq,
            entry.remaining,
        )?;
        round.follow_demand(side, lot, now)
    })?;
    entry.demand_counted = false;
    entry.demand_slot = NO_DEMAND_SLOT;
    Ok(())
}

#[cfg(test)]
mod tests;
