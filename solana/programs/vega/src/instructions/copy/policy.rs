//! Copy-settlement choices the requirements leave open. Each is one switch
//! whose only implemented option is the current ruling, so the code that
//! depends on a choice reads it here and a later decision changes one place.
use crate::{events::CopySkipReason, state::copy::Strategy};

/// How a leader fill that took liquidity (the leader's order was marketable)
/// is copied. The leader's order fills first and in full at the makers'
/// prices, market and limit alike; followers then fill only against the book
/// it left, so a slice never changes the leader's price.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarketableLeader {
    /// The fill starts or grows the order's uncopied run like a resting
    /// fill, and a later slice copies it from the book left after it.
    CopiedAfterLeader,
}

pub const MARKETABLE_LEADER: MarketableLeader = MarketableLeader::CopiedAfterLeader;

/// Whether a slice may copy a fill in which the leader took liquidity.
pub fn taker_fill_is_copyable(p: MarketableLeader) -> bool {
    match p {
        MarketableLeader::CopiedAfterLeader => true,
    }
}

/// Which fills of a leader order one slice copies. The PRD proposes a
/// one-second collection window; the current ruling copies the whole
/// uncopied run of one order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunCollection {
    /// Every not-yet-copied fill of one leader order forms one run, ready to
    /// open as soon as it exists.
    WholeOrder,
}

pub const RUN_COLLECTION: RunCollection = RunCollection::WholeOrder;

/// Whether a run whose first fill was at `run_first_ts` may be opened at
/// `now_ts` (both unix seconds).
pub fn run_ready_to_open(p: RunCollection, _run_first_ts: i64, _now_ts: i64) -> bool {
    match p {
        RunCollection::WholeOrder => true,
    }
}

/// Why a follower's exit is not mirrored because of the leader's strategy
/// as it stands when a chunk runs, if ever. The current ruling is never: a
/// compliance hold applies to the fills made during it, which the record
/// counts as they are made (`StrategyFill::run_exit_held_quantity`) and no
/// exit mirrors. Fills made before a hold were eligible when made, and
/// stopping their exits would leave followers holding exposure the leader
/// has left, with no later exit to remove it. A leader's own pause or
/// wind-down never stops exits either. Entries are stopped by the strategy
/// read at chunk time (`follower::strategy_skip`).
pub fn held_exit_skip(_strategy: &Strategy) -> Option<CopySkipReason> {
    None
}

/// How the slice midpoint is rounded from the best bid and ask. The PRD
/// leaves midpoint precision and grid rounding for approval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MidpointRounding {
    /// `floor((bid + ask) / 2)` in price micro-units.
    FloorMicro,
}

pub const MIDPOINT_ROUNDING: MidpointRounding = MidpointRounding::FloorMicro;

#[cfg(test)]
mod tests;
