//! A trader account's health read whole in two parts (positions; cash,
//! collateral and debt), each within the 64-account lock limit, and stored
//! for liquidation steps that cannot read every account again.
//!
//! Nothing in it is caller-supplied: only `snapshot_health_positions` and
//! `snapshot_health_collateral` write it, from canonical accounts. Every
//! amount is in exact units (cash units × `BASE_SCALE`) unless stated.
use crate::errors::VegaError;
use anchor_lang::prelude::*;

pub use crate::constants::HEALTH_SNAPSHOT_SEED;

pub const HEALTH_SNAPSHOT_VERSION: u8 = 3;
/// Markets a snapshot holds: the portfolio's position limit.
pub const MAX_SNAPSHOT_MARKETS: usize = 8;
/// Collateral mints a snapshot holds. A trader with more cannot be
/// snapshotted (`SnapshotMismatch`); the account-lock budget assumes 8.
pub const MAX_SNAPSHOT_MINTS: usize = 8;

/// `parts_done`: part 1 written.
pub const SNAPSHOT_PART_POSITIONS: u8 = 1;
/// `parts_done`: parts 1 and 2 written (complete).
pub const SNAPSHOT_COMPLETE: u8 = 2;

/// One held market at part 1.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct SnapshotMarket {
    pub market: Pubkey,
    /// Cross (true) or isolated: only cross legs count in cross equity.
    pub cross: bool,
    /// Signed size, base atoms.
    pub quantity: i128,
    /// |quantity| × mark, base atoms × price (6 decimals).
    pub notional: u128,
    /// The anchor prices the band is measured from; never re-anchored.
    pub anchor_mark: u64,
    pub anchor_safety: u64,
    /// Initial and maintenance requirement, exact units, rounded up.
    pub im_req: u128,
    pub mm_req: u128,
    /// The market's funding sequence (interval number) at part 1.
    pub funding_sequence: u64,
    /// Unrealized P&L at the mark, less pending funding, exact units.
    pub upnl: i128,
}

impl SnapshotMarket {
    pub const LEN: usize = 32 + 1 + 16 + 16 + 8 + 8 + 16 + 16 + 8 + 16;
}

/// One collateral mint at part 2, as the collateral credit of a deposit
/// during the snapshot values it.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct SnapshotMint {
    pub mint: Pubkey,
    /// The price part 2 read; 0 when the token counted nothing.
    pub price: u64,
    pub decimals: u8,
    pub haircut_bps: u16,
    pub share_bps: u16,
    /// The token's counted value (haircut applied), cash units, including
    /// the value of every deposit credited since part 2.
    pub value: u128,
}

impl SnapshotMint {
    pub const LEN: usize = 32 + 8 + 1 + 2 + 2 + 16;
}

/// The snapshot proper, shared by `HealthSnapshot` and (from begin on) the
/// liquidation event.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Default, PartialEq, Eq, Debug)]
pub struct SnapshotData {
    pub snapshot_seq: u64,
    pub parts_done: u8,
    pub writer: Pubkey,
    /// Invalidation counters recorded at part 1.
    pub health_seq_at: u64,
    pub risk_epoch_at: u64,
    pub funding_publications_at: u64,
    /// Credit counters at part 2 (credits before it are in what it read).
    pub quote_credit_at: u128,
    pub collateral_credit_at: u128,
    /// The forced-purchase debit counter at part 2.
    pub quote_debit_at: u128,
    /// The debt pool's rate in force at part 2 (bps a year) and when the
    /// debt was valued; the rate-setting revision is 0 until vega-liquidity
    /// carries one (consumers then charge the model's maximum rate).
    pub rate_revision_at: u64,
    pub debt_rate_bps: u32,
    pub accrual_ts: i64,
    pub part1_slot: u64,
    pub part1_ts: i64,
    pub part2_slot: u64,
    pub completed_ts: i64,
    /// Cross equity, IM, MM; the collateral the line recognizes (cash units)
    /// and everything the line owes (cash units).
    pub equity: i128,
    pub im: u128,
    pub mm: u128,
    pub recognized_collateral: u128,
    pub debt: u128,
    /// The cross cash part 2 read (exact units).
    pub cash_at: i128,
    /// Inputs of the line cap at part 2: the haircut credit H before the
    /// cap, drawn principal P and reservation R (atoms), the recognition
    /// mode, and the own cash (cross cash less the line's debt, floored at
    /// 0, as the borrow maths' `own_cash`) the share cap used.
    pub collateral_h: u128,
    pub principal: u64,
    pub reserved: u64,
    pub recognition: u8,
    pub own_cash_at: u128,
    /// The largest price band of the policy's markets at part 2: a
    /// collateral deposit is credited at the snapshot price less this band.
    pub collateral_band_bps: u16,
    /// `collateral_margin` at part 2: off, collateral counts (and credits) 0.
    pub collateral_counts: bool,
    /// The settlement rate the equity values the shares at (USDaf per share
    /// × 10^9) and the shares it values (cash-scale units): set at part 2,
    /// then by every write of a cash delta into the equity (`rebase_rate`).
    /// A step valuing at another rate adjusts the equity by `shares_at ×
    /// (rate − rate_at)`, against the trader.
    pub rate_at: u64,
    pub shares_at: i128,
    /// At most `MAX_SNAPSHOT_MARKETS` and `MAX_SNAPSHOT_MINTS`. Vectors, so
    /// they are deserialized on the heap, not in one SBF stack frame.
    pub markets: Vec<SnapshotMarket>,
    pub mints: Vec<SnapshotMint>,
}

impl SnapshotData {
    pub const LEN: usize = 8 + 1 + 32 // seq, parts, writer
        + 8 * 3 // counters
        + 16 * 3 // credit counters and the debit counter
        + 8 + 4 + 8 // rate revision, rate, accrual
        + 8 * 4 // part-1 slot and time, part-2 slot, completed
        + 16 * 5 // equity, im, mm, recognized, debt
        + 16 // cash_at
        + 16 + 8 + 8 + 1 + 16 // line-cap inputs
        + 2 + 1 // band, counts
        + 8 + 16 // rate_at, shares_at
        + 4 + SnapshotMarket::LEN * MAX_SNAPSHOT_MARKETS
        + 4 + SnapshotMint::LEN * MAX_SNAPSHOT_MINTS;

    /// The listed markets.
    pub fn markets(&self) -> &[SnapshotMarket] {
        &self.markets
    }

    /// The listed mints.
    pub fn mints(&self) -> &[SnapshotMint] {
        &self.mints
    }

    /// Values the snapshot's shares at `rate` from now on, before a cash
    /// delta measured at `rate` is written into the equity: the equity takes
    /// the change of the shares it values (`shares_at`) from `rate_at` to
    /// `rate` (`rate_adjustment`, against the trader) and `rate_at` becomes
    /// `rate`. The writer then sets `shares_at` to the bucket's shares after
    /// its change, so every share is valued once, at the latest rate.
    pub fn rebase_rate(&mut self, rate: u64) -> Result<()> {
        let adjustment =
            crate::math::health_snapshot::rate_adjustment(self.shares_at, self.rate_at, rate)?;
        self.equity = self
            .equity
            .checked_add(adjustment)
            .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))?;
        self.rate_at = rate;
        Ok(())
    }

    /// Applies one reducing fill of `market` to a complete snapshot: the leg
    /// becomes `quantity` with `basis` (valued at its part-1 anchor), equity
    /// moves by the cross cash change `cash_delta` and the leg's uPnL change,
    /// less `fee` (exact units) and, when collateral counts, what the cash
    /// fall can take from collateral under its share cap. Rounded against the
    /// trader throughout.
    pub fn apply_reduction(
        &mut self,
        market: &Pubkey,
        quantity: i128,
        basis: i128,
        cash_delta: i128,
        fee: i128,
    ) -> Result<()> {
        use crate::math::health_snapshot::{
            collateral_share_charge, equity_after_reduction, reduced_leg, SnapshotLeg,
        };
        require!(
            self.parts_done == SNAPSHOT_COMPLETE,
            crate::errors::LiquidationError::SnapshotIncomplete
        );
        let entry = self
            .markets
            .iter_mut()
            .find(|m| m.market == *market)
            .ok_or_else(|| error!(crate::errors::LiquidationError::SnapshotMismatch))?;
        let old = SnapshotLeg {
            quantity: entry.quantity,
            notional: entry.notional,
            im_req: entry.im_req,
            mm_req: entry.mm_req,
            upnl: entry.upnl,
        };
        let new = reduced_leg(old, quantity, basis, entry.anchor_mark)?;
        let shares: Vec<u16> = if self.collateral_counts {
            self.mints.iter().map(|m| m.share_bps).collect()
        } else {
            vec![]
        };
        let charge = collateral_share_charge(
            self.cash_at,
            cash_delta,
            self.debt,
            &shares,
            self.recognized_collateral,
        )?
        .checked_add(fee)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
        let (equity, im, mm) =
            equity_after_reduction((self.equity, self.im, self.mm), old, new, cash_delta, charge)?;
        entry.quantity = new.quantity;
        entry.notional = new.notional;
        entry.im_req = new.im_req;
        entry.mm_req = new.mm_req;
        entry.upnl = new.upnl;
        self.equity = equity;
        self.im = im;
        self.mm = mm;
        self.cash_at = self
            .cash_at
            .checked_add(cash_delta)
            .ok_or_else(|| error!(VegaError::MathOverflow))?;
        Ok(())
    }

    /// Whether part 1 is still within `max_age` at `now`: part 2 accepts an
    /// age equal to the max, so the snapshot stays locked through it.
    pub fn young(&self, now: i64, max_age_secs: u32) -> Result<bool> {
        let age = now
            .checked_sub(self.part1_ts)
            .ok_or_else(|| error!(VegaError::MathOverflow))?;
        Ok(self.parts_done > 0 && age <= i64::from(max_age_secs))
    }
}

#[account]
pub struct HealthSnapshot {
    pub version: u8,
    pub bump: u8,
    pub trader_account: Pubkey,
    /// The cash pool whose cash and positions it read.
    pub pool: Pubkey,
    /// Paid the rent; receives it back at close.
    pub payer: Pubkey,
    pub data: SnapshotData,
}

impl HealthSnapshot {
    pub const LEN: usize = 8 + 1 + 1 + 32 + 32 + 32 + SnapshotData::LEN;
}

#[cfg(test)]
mod tests;
