//! The shared liquidation round of one market: the round clock, and for each
//! book side the declared depth, the quota, what every event filled, the
//! failure streak and the demand table (one record per event, kept in step
//! by every path that changes an event's demand).
//!
//! Zero-copy (8,964 bytes): no instruction deserializes the table. Every
//! multi-byte field is a little-endian byte array, so the struct has
//! alignment 1 and no padding, and the size is exactly the design's.
use crate::errors::LiquidationError;
use crate::state::liquidation_event::NO_DEMAND_SLOT;
use anchor_lang::prelude::*;

pub use crate::constants::LIQUIDATION_ROUND_SEED;

pub const LIQUIDATION_ROUND_VERSION: u8 = 1;
/// Demand records per side; an event finding none free proceeds without one
/// (a full table never refuses an event).
pub const DEMAND_RECORDS_PER_SIDE: usize = 128;
/// A side: 0 = bids (long victims close into them), 1 = asks.
pub const ROUND_SIDES: usize = 2;

macro_rules! le_field {
    ($get:ident, $set:ident, $field:ident, $t:ty) => {
        pub fn $get(&self) -> $t {
            <$t>::from_le_bytes(self.$field)
        }
        pub fn $set(&mut self, v: $t) {
            self.$field = v.to_le_bytes();
        }
    };
}

/// One event's demand on one side (34 bytes).
#[zero_copy]
#[derive(Default, Debug, PartialEq, Eq)]
pub struct DemandRecord {
    pub event_seq: [u8; 8],
    pub remaining_q: [u8; 8],
    pub remaining_at_open_q: [u8; 8],
    pub fair_lots: [u8; 4],
    pub filled_this_round: [u8; 4],
    /// Rounds the event waited without a leftover lot; saturating.
    pub rounds_waited: u8,
    /// 1 while the record holds an event, 0 when free.
    pub live: u8,
}

impl DemandRecord {
    pub const LEN: usize = 8 * 3 + 4 * 2 + 1 + 1;
    le_field!(event_seq, set_event_seq, event_seq, u64);
    le_field!(remaining_q, set_remaining_q, remaining_q, u64);
    le_field!(
        remaining_at_open_q,
        set_remaining_at_open_q,
        remaining_at_open_q,
        u64
    );
    le_field!(fair_lots, set_fair_lots, fair_lots, u32);
    le_field!(
        filled_this_round,
        set_filled_this_round,
        filled_this_round,
        u32
    );
}

/// One book side of the round (64 bytes of totals + the table).
#[zero_copy]
#[derive(Debug, PartialEq, Eq)]
pub struct RoundSide {
    pub declared_depth_q: [u8; 8],
    pub quota_q: [u8; 8],
    pub filled_q: [u8; 8],
    pub open_events: [u8; 2],
    pub open_remaining_q: [u8; 8],
    pub open_remaining_at_open_q: [u8; 8],
    pub events_at_open: [u8; 2],
    pub fail_streak: [u8; 4],
    pub streak_start_seq: [u8; 8],
    pub streak_start_ts: [u8; 8],
    pub records: [DemandRecord; DEMAND_RECORDS_PER_SIDE],
}

impl RoundSide {
    pub const HEADER_LEN: usize = 8 * 7 + 2 * 2 + 4;
    pub const LEN: usize = Self::HEADER_LEN + DemandRecord::LEN * DEMAND_RECORDS_PER_SIDE;
    le_field!(
        declared_depth_q,
        set_declared_depth_q,
        declared_depth_q,
        u64
    );
    le_field!(quota_q, set_quota_q, quota_q, u64);
    le_field!(filled_q, set_filled_q, filled_q, u64);
    le_field!(open_events, set_open_events, open_events, u16);
    le_field!(
        open_remaining_q,
        set_open_remaining_q,
        open_remaining_q,
        u64
    );
    le_field!(
        open_remaining_at_open_q,
        set_open_remaining_at_open_q,
        open_remaining_at_open_q,
        u64
    );
    le_field!(events_at_open, set_events_at_open, events_at_open, u16);
    le_field!(fail_streak, set_fail_streak, fail_streak, u32);
    le_field!(
        streak_start_seq,
        set_streak_start_seq,
        streak_start_seq,
        u64
    );
    le_field!(streak_start_ts, set_streak_start_ts, streak_start_ts, i64);

    /// The first free record, if any (a full table never refuses: the event proceeds without one).
    pub fn free_record(&self) -> Option<usize> {
        self.records.iter().position(|r| r.live == 0)
    }

    /// Counts an event's demand on this side and gives it a free record:
    /// returns the record index, or `NO_DEMAND_SLOT` when the table is full
    /// (the event still counts in the side's totals and fills without a fair
    /// share). A record taken mid-round is not in this round's fair split
    /// (`remaining_at_open_q` 0).
    pub fn register(&mut self, event_seq: u64, remaining: u64) -> Result<u8> {
        let events = self.open_events().checked_add(1).ok_or_else(overflow)?;
        let total = self
            .open_remaining_q()
            .checked_add(remaining)
            .ok_or_else(overflow)?;
        self.set_open_events(events);
        self.set_open_remaining_q(total);
        Ok(match self.free_record() {
            Some(i) => {
                self.records[i] = DemandRecord::default();
                let r = &mut self.records[i];
                r.set_event_seq(event_seq);
                r.set_remaining_q(remaining);
                r.live = 1;
                u8::try_from(i).map_err(|_| overflow())?
            }
            None => NO_DEMAND_SLOT,
        })
    }

    /// The event's record, checked to be live and the event's own.
    fn record_mut(&mut self, slot: u8, event_seq: u64) -> Result<Option<&mut DemandRecord>> {
        if slot == NO_DEMAND_SLOT {
            return Ok(None);
        }
        let r = self
            .records
            .get_mut(usize::from(slot))
            .ok_or_else(|| error!(LiquidationError::EventMismatch))?;
        require!(
            r.live == 1 && r.event_seq() == event_seq,
            LiquidationError::EventMismatch
        );
        Ok(Some(r))
    }

    /// Lowers an event's demand by `by` (its live size fell): the side's
    /// open total and the event's record move together.
    pub fn lower(&mut self, slot: u8, event_seq: u64, by: u64) -> Result<()> {
        let total = self
            .open_remaining_q()
            .checked_sub(by)
            .ok_or_else(overflow)?;
        if let Some(r) = self.record_mut(slot, event_seq)? {
            let left = r.remaining_q().checked_sub(by).ok_or_else(overflow)?;
            r.set_remaining_q(left);
        }
        self.set_open_remaining_q(total);
        Ok(())
    }

    /// An event's fair share and what it filled this round, in lots: (0, 0)
    /// for an event without a record (it has no fair share).
    pub fn fair_progress(&mut self, slot: u8, event_seq: u64) -> Result<(u32, u32)> {
        Ok(match self.record_mut(slot, event_seq)? {
            Some(r) => (r.fair_lots(), r.filled_this_round()),
            None => (0, 0),
        })
    }

    /// Adds `lots` to an event's fills this round (no record: nothing).
    pub fn add_filled_lots(&mut self, slot: u8, event_seq: u64, lots: u32) -> Result<()> {
        if let Some(r) = self.record_mut(slot, event_seq)? {
            let next = r.filled_this_round().checked_add(lots).ok_or_else(overflow)?;
            r.set_filled_this_round(next);
        }
        Ok(())
    }

    /// Removes an event's demand (`remaining` left of it) from this side and
    /// frees its record.
    pub fn remove(&mut self, slot: u8, event_seq: u64, remaining: u64) -> Result<()> {
        let total = self
            .open_remaining_q()
            .checked_sub(remaining)
            .ok_or_else(overflow)?;
        let events = self.open_events().checked_sub(1).ok_or_else(overflow)?;
        if let Some(r) = self.record_mut(slot, event_seq)? {
            *r = DemandRecord::default();
        }
        self.set_open_remaining_q(total);
        self.set_open_events(events);
        // With no event left the side has nothing to fail for: a streak of
        // an earlier population must not count toward a later event's
        // position ADL.
        if events == 0 {
            self.set_fail_streak(0);
            self.set_streak_start_seq(0);
            self.set_streak_start_ts(0);
        }
        Ok(())
    }
}

/// The canonical round address of (pool, market) and its bump:
/// `[LIQUIDATION_ROUND_SEED, pool, perp_market]`.
pub fn liquidation_round_address(pool: &Pubkey, perp_market: &Pubkey) -> (Pubkey, u8) {
    Pubkey::find_program_address(
        &[LIQUIDATION_ROUND_SEED, pool.as_ref(), perp_market.as_ref()],
        &crate::ID,
    )
}

/// Runs `f` on the round account's data in place (zero-copy). The account
/// must be owned here, the round's size and carry its discriminator; the
/// caller has checked its address.
pub fn with_round<R>(
    ai: &AccountInfo,
    f: impl FnOnce(&mut LiquidationMarketRound) -> Result<R>,
) -> Result<R> {
    require!(
        *ai.owner == crate::ID && ai.data_len() == LiquidationMarketRound::LEN,
        LiquidationError::RoundAccountMismatch
    );
    let mut data = ai.try_borrow_mut_data()?;
    let disc = LiquidationMarketRound::DISCRIMINATOR;
    require!(
        data[..disc.len()] == *disc,
        LiquidationError::RoundAccountMismatch
    );
    let round: &mut LiquidationMarketRound = bytemuck::try_from_bytes_mut(&mut data[disc.len()..])
        .map_err(|_| error!(LiquidationError::RoundAccountMismatch))?;
    f(round)
}

fn overflow() -> Error {
    error!(crate::errors::VegaError::MathOverflow)
}

#[account(zero_copy)]
#[derive(Debug, PartialEq, Eq)]
pub struct LiquidationMarketRound {
    pub version: u8,
    pub bump: u8,
    pub pool: Pubkey,
    pub perp_market: Pubkey,
    pub market_index: [u8; 2],
    /// Counted rounds opened so far; 0 = none.
    pub round_seq: [u8; 8],
    pub round_started_ts: [u8; 8],
    pub round_ends_ts: [u8; 8],
    pub sides: [RoundSide; ROUND_SIDES],
    /// Per side, the `round_started_ts` of the round whose fair shares were
    /// allocated (once per round); 0 = never.
    pub allocated_round_ts: [[u8; 8]; ROUND_SIDES],
    pub reserved: [u8; 16],
}

impl LiquidationMarketRound {
    pub const LEN: usize =
        8 + 1 + 1 + 32 + 32 + 2 + 8 + 8 + 8 + RoundSide::LEN * ROUND_SIDES + 8 * ROUND_SIDES + 16;
    le_field!(market_index, set_market_index, market_index, u16);
    le_field!(round_seq, set_round_seq, round_seq, u64);
    le_field!(
        round_started_ts,
        set_round_started_ts,
        round_started_ts,
        i64
    );
    le_field!(round_ends_ts, set_round_ends_ts, round_ends_ts, i64);

    /// Follows a fall in `side`'s demand inside the open round: the quota
    /// becomes `max(filled, min(quota, lots_floor(filled + open demand)))`,
    /// so demand that left (a trader closing its own position, an event
    /// ending) can never make the round look failed, and when the last
    /// event leaves the round closes as served. A round that has ended keeps
    /// its quota: its outcome is fixed at its end.
    pub fn follow_demand(&mut self, side: usize, lot: u64, now: i64) -> Result<()> {
        require!(lot > 0, crate::errors::MarketRulesError::InvalidMarketRules);
        let ends = self.round_ends_ts();
        if ends == 0 || now >= ends {
            return Ok(());
        }
        let s = self
            .sides
            .get_mut(side)
            .ok_or_else(|| error!(LiquidationError::PolicyValueInvalid))?;
        let filled = s.filled_q();
        let reachable = filled
            .checked_add(s.open_remaining_q())
            .ok_or_else(overflow)?;
        let reachable = reachable - reachable % lot;
        s.set_quota_q(filled.max(s.quota_q().min(reachable)));
        Ok(())
    }

    /// When `side`'s fair shares were last allocated (the round's start).
    pub fn allocated_ts(&self, side: usize) -> i64 {
        i64::from_le_bytes(self.allocated_round_ts[side])
    }

    pub fn set_allocated_ts(&mut self, side: usize, ts: i64) {
        self.allocated_round_ts[side] = ts.to_le_bytes();
    }
}

#[cfg(test)]
mod tests;
