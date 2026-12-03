//! The liquidation event's lock on ordinary fills.
//!
//! While a trader account is locked in a liquidation event
//! (`FundingCash::liquidation_event_seq` non-zero), a fill leg that would add
//! to or flip its position is refused (`EventLocked`). A leg that only
//! reduces it settles, but must carry the account's event and the market's
//! round account at the end of the fill's remaining accounts, so the event's
//! demand follows the live position: the event's `remaining` drops to the
//! live size and the round's open demand by the same amount; at zero the
//! demand leaves the market. Without them the fill is refused
//! (`DemandStale`), so stale demand can never make a round look failed and
//! pull an event into position ADL early. The trader's own fill takes
//! nothing from the round quota.
//!
//! Only a pair fill's named maker and taker (and a strategy fill's, which
//! settles through the same path) can carry the accounts; a locked further
//! maker of a group fill or a locked maker of a copy leg is refused, and the
//! sequencer routes its reducing order as a pair fill.
use crate::errors::{LiquidationError, VegaError};
use crate::events::LiquidationDemandLowered;
use crate::state::{
    funding::FundingCash, liquidation_event_address, liquidation_round_address, with_round,
    LiquidationEvent,
};
use anchor_lang::prelude::*;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

/// Whether a leg of `size` (bought when `buys`) only reduces `position`:
/// it moves the position toward zero and never past it.
pub(crate) fn leg_reduces(position: i128, buys: bool, size: u64) -> bool {
    let size = i128::from(size);
    if size == 0 {
        return true;
    }
    if buys {
        position < 0 && size <= position.saturating_neg()
    } else {
        position > 0 && size <= position
    }
}

/// Refuses a leg that adds risk to a locked account (`EventLocked`).
pub(crate) fn require_locked_leg_reduces(
    cash: &FundingCash,
    position: i128,
    buys: bool,
    size: u64,
) -> Result<()> {
    require!(
        cash.liquidation_event_seq == 0 || leg_reduces(position, buys, size),
        LiquidationError::EventLocked
    );
    Ok(())
}

/// A leg of a locked account on a path that cannot carry its event and
/// round: `EventLocked` when it adds risk, `DemandStale` when it reduces.
pub(crate) fn refuse_locked_leg(
    cash: &FundingCash,
    position: i128,
    buys: bool,
    size: u64,
) -> Result<()> {
    require_locked_leg_reduces(cash, position, buys, size)?;
    require!(
        cash.liquidation_event_seq == 0,
        LiquidationError::DemandStale
    );
    Ok(())
}

/// A locked party of a fill: its trader account and lock.
#[derive(Clone, Copy)]
pub(crate) struct LockedParty {
    pub trader_account: Pubkey,
    pub event_seq: u64,
}

/// The demand accounts a fill carries: one event per locked party, in party
/// order (maker, taker), then the market's round.
pub(crate) struct DemandAccounts<'a, 'info> {
    pub events: Vec<(LockedParty, &'a AccountInfo<'info>)>,
    pub round: &'a AccountInfo<'info>,
}

/// Splits the demand accounts off the end of `remaining` for `parties` (the
/// locked ones only, in order). Returns the remaining accounts without them.
/// Each must be the canonical, writable, program-owned account; anything
/// missing or different is `DemandStale`.
pub(crate) fn split_demand_accounts<'a, 'info>(
    remaining: &'a [AccountInfo<'info>],
    parties: &[LockedParty],
    pool: &Pubkey,
    market: &Pubkey,
) -> Result<(&'a [AccountInfo<'info>], Option<DemandAccounts<'a, 'info>>)> {
    if parties.is_empty() {
        return Ok((remaining, None));
    }
    let k = parties.len() + 1;
    require!(remaining.len() >= k, LiquidationError::DemandStale);
    let (rest, tail) = remaining.split_at(remaining.len() - k);
    let usable = |ai: &AccountInfo, key: Pubkey| {
        ai.key() == key && ai.is_writable && !ai.is_signer && *ai.owner == crate::ID
    };
    let mut events = Vec::with_capacity(parties.len());
    for (p, ai) in parties.iter().zip(tail.iter()) {
        let (key, _) = liquidation_event_address(&p.trader_account);
        require!(usable(ai, key), LiquidationError::DemandStale);
        events.push((*p, ai));
    }
    let (round_key, _) = liquidation_round_address(pool, market);
    let round = &tail[k - 1];
    require!(usable(round, round_key), LiquidationError::DemandStale);
    Ok((rest, Some(DemandAccounts { events, round })))
}

/// The event's `remaining` in a market after the live size became `live`:
/// never above it. Returns (new remaining, how much it fell).
pub(crate) fn demand_after(remaining: u64, live: u64) -> (u64, u64) {
    let next = remaining.min(live);
    (next, remaining - next)
}

/// A locked party's position in the traded market after the fill and how
/// much its cross cash moved (exact units).
#[derive(Clone, Copy, Debug)]
pub(crate) struct OwnFill {
    pub quantity: i128,
    pub basis: i128,
    pub cash_delta: i128,
    /// The rate the cash delta was measured at, and the cross bucket's
    /// shares after the fill: the snapshot is rebased at the rate before the
    /// delta is written (`SnapshotData::rebase_rate`).
    pub rate: u64,
    pub shares: i128,
}

/// Whether a locked party's own fill in `market` can be written into the
/// event's snapshot as a delta: the snapshot is complete and lists `market`
/// as a cross leg.
pub(crate) fn delta_applies(snapshot: &crate::state::SnapshotData, market: &Pubkey) -> bool {
    snapshot.parts_done == crate::state::SNAPSHOT_COMPLETE
        && snapshot
            .markets
            .iter()
            .any(|m| m.market == *market && m.cross)
}

/// After a locked party's own reducing fill: writes the fill's delta into
/// the event's snapshot and lowers the event's demand in `market` to the
/// live size. Returns false when the snapshot could not take the delta (a
/// refresh is between its parts, it does not list the market, or the leg
/// is isolated): the caller then advances the party's `health_seq`, so the
/// snapshot is refreshed rather than used with a fill it does not include.
#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_demand(
    party: LockedParty,
    event_ai: &AccountInfo,
    round_ai: &AccountInfo,
    pool: &Pubkey,
    market: &Pubkey,
    lot: u64,
    fill: OwnFill,
) -> Result<bool> {
    let mut event = Box::new(LiquidationEvent::try_deserialize(
        &mut event_ai.try_borrow_data()?.as_ref(),
    )?);
    require!(
        event.trader_account == party.trader_account
            && event.pool == *pool
            && event.event_seq == party.event_seq,
        LiquidationError::DemandStale
    );
    // Only a cross leg is in the snapshot's cross equity and margins. An
    // isolated leg's close moves its own compartment (and may release it
    // into cross cash), which the cross totals never counted: applying its
    // delta would credit back a loss the snapshot never held. Such a fill
    // voids the snapshot instead (the caller advances `health_seq`).
    let applied = delta_applies(&event.snapshot, market) && {
        event.snapshot.rebase_rate(fill.rate)?;
        event
            .snapshot
            .apply_reduction(market, fill.quantity, fill.basis, fill.cash_delta, 0)?;
        event.snapshot.shares_at = fill.shares;
        true
    };
    // A fill may realize a new loss: no cover or repayment has run since it.
    event.cover_outcome = crate::state::COVER_NONE;
    event.repaid_since_fill = false;
    let live = u64::try_from(fill.quantity.unsigned_abs()).map_err(|_| overflow())?;
    let event_seq = event.event_seq;
    let lowered = match event
        .markets
        .iter_mut()
        .find(|m| m.market == *market && m.demand_counted)
    {
        None => None,
        Some(entry) => {
            let (next, fell) = demand_after(entry.remaining, live);
            if fell == 0 {
                None
            } else {
                let removed = next == 0;
                let now = Clock::get()?.unix_timestamp;
                with_round(round_ai, |round| {
                    require!(
                        round.pool == *pool && round.perp_market == *market,
                        LiquidationError::DemandStale
                    );
                    let side = round
                        .sides
                        .get_mut(usize::from(entry.side))
                        .ok_or_else(overflow)?;
                    if removed {
                        side.remove(entry.demand_slot, event_seq, entry.remaining)?;
                    } else {
                        side.lower(entry.demand_slot, event_seq, fell)?;
                    }
                    round.follow_demand(usize::from(entry.side), lot, now)
                })?;
                if removed {
                    entry.demand_counted = false;
                    entry.demand_slot = crate::state::NO_DEMAND_SLOT;
                }
                entry.remaining = next;
                Some((next, removed))
            }
        }
    };
    {
        let mut out = event_ai.try_borrow_mut_data()?;
        let mut w: &mut [u8] = &mut out[..];
        event.try_serialize(&mut w)?;
    }
    if let Some((remaining, removed)) = lowered {
        emit!(LiquidationDemandLowered {
            trader_account: party.trader_account,
            event_seq: party.event_seq,
            perp_market: *market,
            remaining,
            removed,
        });
    }
    Ok(applied)
}

#[cfg(test)]
mod tests;
