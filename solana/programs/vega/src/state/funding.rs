//! Funding-domain accounts: pool, market observation, cash, book, portfolio,
//! compartment carry.
use crate::clearing_core::ClearingPortfolio;
use anchor_lang::prelude::*;

/// `CashPool.version`: 4 since `aggregate_shares` was added (198 -> 214
/// bytes), so a reader never takes an older pool for this layout.
pub const CASH_POOL_VERSION: u8 = 4;

/// `FundingCash.version`: 3 since the balance was split into `usd_cash` and
/// `shares` (323 -> 339 bytes).
pub const FUNDING_CASH_VERSION: u8 = 3;

/// units=1: F USD/base/1e12; cash USD/1e12; carry USD/1e18; shares
/// sUSDaf/1e12 (one 6-decimal atom is `BASE_SCALE` units).
#[account]
#[derive(Default)]
pub struct CashPool {
    pub version: u8,
    pub units: u8,
    pub epoch: u64,
    pub vega_state: Pubkey,
    pub quote_mint: Pubkey,
    pub vault_ledger: Pubkey,
    pub vault_token_account: Pubkey,
    /// Σ `FundingCash.usd_cash` plus every isolated compartment's cash
    /// (`ClearingPortfolio.isolated_cash_numerators`, USD), cash units. With
    /// `aggregate_shares` it makes the pool's par sum (`par_aggregate`).
    pub aggregate_cash: i128,
    pub aggregate_carry: i128,
    pub bump: u8,
    /// Counts every `publish_funding_interval`. A health snapshot records it,
    /// so a funding publication after the snapshot, late or on time,
    /// invalidates the snapshot.
    pub funding_publications: u64,
    /// Markets listed in this pool: enabling liquidation needs a policy row
    /// for each of them.
    pub listed_markets: u16,
    /// Whether a fill may open or increase an isolated (compartment)
    /// position. False at creation and written by no instruction: the
    /// liquidation stages value, reduce and sell cross exposure only, so an
    /// isolated position opened now could not be liquidated. The setter
    /// arrives with isolated liquidation. Reducing, closing and withdrawing
    /// freed isolated margin never read it.
    pub isolated_opens_enabled: bool,
    /// Unrealized profit loss ADL took from winners to pay liquidated
    /// traders' losses, still held in open positions (USDaf atoms): the sum
    /// of every cash account's `adl_taken`. Reporting only, never an asset:
    /// no cash moved when it was taken.
    pub adl_deferred_backing: u64,
    /// Σ `FundingCash.shares` of the pool (sUSDaf, cash scale).
    pub aggregate_shares: i128,
}

#[account]
pub struct FundingMarket {
    pub version: u8,
    pub units: u8,
    pub epoch: u64,
    pub pool: Pubkey,
    pub perp_market: Pubkey,
    /// Exact sum of endpoint price_micro * signed rate_millionths.
    pub index_numerator: i128,
    pub sequence: u64,
    pub interval_end: i64,
    pub bump: u8,
}

#[account]
#[derive(Default)]
pub struct FundingCash {
    pub version: u8,
    pub units: u8,
    pub epoch: u64,
    pub pool: Pubkey,
    pub trader_account: Pubkey,
    /// The uncovered loss in USD (cash units): never positive after a
    /// write. The trader's balance itself is `shares`.
    pub usd_cash: i128,
    pub carry: i128,
    pub bump: u8,
    /// The open liquidation event's sequence; 0 when none (not locked).
    pub liquidation_event_seq: u64,
    /// Accrued liquidation fees left unpaid at an event's close (USDaf atoms);
    /// the next event's finish collects them from free cash first.
    pub liquidation_fee_owed: u64,
    /// Advanced by every path that can worsen this account's health, so a
    /// health snapshot taken before it can no longer be used.
    pub health_seq: u64,
    /// Health-improving quote credits (deposits net of debt repaid, claimed
    /// gains), cash units; monotonic. A snapshot adds the growth since it.
    pub quote_credit_total: u128,
    /// Health-improving collateral credits valued against a snapshot, cash
    /// units; monotonic.
    pub collateral_credit_total: u128,
    /// Health a forced-lot purchase removed beyond what it paid (the units'
    /// value at the higher of the snapshot and current price, less the
    /// payment), cash units; monotonic. A snapshot subtracts the growth
    /// since it, so such a purchase never voids a snapshot and never leaves
    /// health overstated.
    pub quote_debit_total: u128,
    /// End of the pre-liquidation hold (unix seconds); held while
    /// `now < hold_until_ts`. 0 when never held.
    pub hold_until_ts: i64,
    /// The snapshot sequence whose part 1 set the hold.
    pub hold_snapshot_seq: u64,
    /// Start of the current hold episode: renewals never take the hold past
    /// this plus the policy's `max_hold_secs`.
    pub hold_started_ts: i64,
    /// Unspent insurance budget carried from an event ended by the escape;
    /// the largest u64 when none.
    pub carried_budget: u64,
    /// The sale liquidation fee the trader's open uncovered-loss lot still
    /// has to raise (USDaf atoms; to the insurance fund). Set when the lot
    /// opens, lowered by its purchases, cleared when it ends, is cancelled
    /// or is taken over by a liquidation; 0 while no such lot is open. One
    /// forced lot per trader at a time keeps it unambiguous.
    pub forced_lot_liquidation_fee_due: u64,
    /// The auction fee the same lot still has to raise (to the debt pool).
    pub forced_lot_auction_fee_due: u64,
    /// Unrealized profit loss ADL took from this account's positions, per
    /// market (USDaf atoms): `MAX_ADL_TAKEN` records of a market index
    /// (`PerpMarket.market_index`, u16 LE) and an amount (u64 LE), each record
    /// packed as bytes so every fill's read and write of the cash account
    /// copies a record in one block. A partial close removes its share (rounded down, the
    /// rest stays with the remaining size), a full close or a flip removes
    /// all of it; the pool's `adl_deferred_backing` follows.
    pub adl_taken: [[u8; ADL_TAKEN_RECORD]; MAX_ADL_TAKEN],
    /// When the account's last liquidation event lock ended (its finish or
    /// its escape; unix seconds); 0 while it never was locked. A lock
    /// blocks every held buyer of the account's held units, so a held
    /// sale's curve starts no earlier than this.
    pub unlocked_ts: i64,
    /// The trader's balance in sUSDaf shares (cash scale: one atom is
    /// `BASE_SCALE` units), never negative. At most one of `shares` and
    /// `usd_cash` is non-zero after a write.
    pub shares: i128,
}

/// Positions an account holds at most, so the most `adl_taken` records it
/// can need.
pub const MAX_ADL_TAKEN: usize = 8;
/// Bytes of one `adl_taken` record: market index, amount.
pub const ADL_TAKEN_RECORD: usize = 2 + 8;
pub const ADL_TAKEN_BYTES: usize = ADL_TAKEN_RECORD * MAX_ADL_TAKEN;

/// One `adl_taken` record; `amount` 0 is a free record.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct AdlTaken {
    pub market_index: u16,
    pub amount: u64,
}

#[account]
pub struct FundingPortfolio {
    pub version: u8,
    pub units: u8,
    pub epoch: u64,
    pub state: ClearingPortfolio,
    pub entries: [i128; 8],
}

#[account]
pub struct FundingBook {
    pub version: u8,
    pub units: u8,
    pub epoch: u64,
    pub pool: Pubkey,
    pub perp_market: Pubkey,
    pub quantity: i128,
    pub basis_numerator: i128,
    pub funding_basis_numerator: i128,
    pub bump: u8,
}

#[account]
pub struct FundingCompartmentCarry {
    pub version: u8,
    pub units: u8,
    pub epoch: u64,
    pub pool: Pubkey,
    pub trader_account: Pubkey,
    pub portfolio: Pubkey,
    pub isolated_carry: [i128; 8],
    pub bump: u8,
}

// Exact account sizes, discriminator included. The funding loaders compare
// `data_len()` against these numbers, so an initialiser must allocate exactly them.
impl CashPool {
    pub const LEN: usize = 8 + 1 + 1 + 8 + 32 * 4 + 16 + 16 + 1 + 8 + 2 + 1 + 8
        // aggregate_shares
        + 16;
}

impl FundingMarket {
    pub const LEN: usize = 8 + 1 + 1 + 8 + 32 + 32 + 16 + 8 + 8 + 1;
}

impl FundingCash {
    pub const LEN: usize = 8 + 1 + 1 + 8 + 32 + 32 + 16 + 16 + 1
        // liquidation_event_seq, liquidation_fee_owed, health_seq
        + 8 * 3
        // quote_credit_total, collateral_credit_total, quote_debit_total
        + 16 * 3
        // hold_until_ts, hold_snapshot_seq, hold_started_ts, carried_budget
        + 8 * 4
        // forced_lot_liquidation_fee_due, forced_lot_auction_fee_due
        + 8 * 2
        + ADL_TAKEN_BYTES
        // unlocked_ts
        + 8
        // shares
        + 16;
}

impl FundingBook {
    pub const LEN: usize = 8 + 1 + 1 + 8 + 32 + 32 + 16 * 3 + 1;
}

impl FundingPortfolio {
    pub const LEN: usize = crate::clearing_core::CLEARING_PORTFOLIO_LEN + 10 + 128;
}

impl CashPool {
    /// This pool is a cash pool of `root` at `epoch` (its address is
    /// checked by the caller's seeds).
    pub fn require_binding(&self, epoch: u64, root: &Pubkey) -> Result<()> {
        require!(
            self.version == CASH_POOL_VERSION && self.epoch == epoch && self.vega_state == *root,
            crate::clearing_core::ClearingError::Binding
        );
        Ok(())
    }
}

impl CashPool {
    /// Σ balances at par (`aggregate_cash + aggregate_shares`): the sum a
    /// path that does not convert yet works with.
    pub fn par_aggregate(&self) -> Result<i128> {
        self.aggregate_cash
            .checked_add(self.aggregate_shares)
            .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))
    }

    /// The aggregates the custody checks read, as stored.
    pub fn totals(&self) -> crate::math::share_ledger::PoolTotals {
        crate::math::share_ledger::PoolTotals {
            shares: self.aggregate_shares,
            usd: self.aggregate_cash,
            carry: self.aggregate_carry,
        }
    }

    /// The pool's totals once `cash`'s stored bucket becomes `next`, as
    /// `FundingCash::set_bucket` would write them, without writing: each
    /// part's change moves the matching aggregate. A withdrawal's floor
    /// reads these, so the withdrawer's own normalisation (a USD loss beside
    /// shares absorbed at the rate) is in the totals just as it is already in
    /// the reconciled `pending_loss_total`.
    pub fn totals_with_bucket(
        &self,
        cash: &FundingCash,
        next: crate::math::share_ledger::Bucket,
    ) -> Result<crate::math::share_ledger::PoolTotals> {
        let overflow = || error!(crate::errors::VegaError::MathOverflow);
        let next = next.check()?;
        let shares = self
            .aggregate_shares
            .checked_add(next.shares.checked_sub(cash.shares).ok_or_else(overflow)?)
            .ok_or_else(overflow)?;
        require!(shares >= 0, crate::errors::SettlementRateError::UnsplitBalance);
        let usd = self
            .aggregate_cash
            .checked_add(next.usd.checked_sub(cash.usd_cash).ok_or_else(overflow)?)
            .ok_or_else(overflow)?;
        Ok(crate::math::share_ledger::PoolTotals {
            shares,
            usd,
            carry: self.aggregate_carry,
        })
    }

    /// Writes the totals a converting path computed from its buckets
    /// (`FundingCash::store_bucket`): the pool's shares are a sum of
    /// non-negative balances, so below zero the pool is corrupted
    /// (`UnsplitBalance`).
    pub fn store_totals(&mut self, t: crate::math::share_ledger::PoolTotals) -> Result<()> {
        require!(
            t.shares >= 0,
            crate::errors::SettlementRateError::UnsplitBalance
        );
        self.aggregate_shares = t.shares;
        self.aggregate_cash = t.usd;
        self.aggregate_carry = t.carry;
        Ok(())
    }

    /// Writes a new par sum: the USD part is what is not shares. Together
    /// with `FundingCash::set_par_balance` (which keeps the par sum while it
    /// moves value between the two parts) the order of the two writes does
    /// not matter.
    pub fn set_par_aggregate(&mut self, par: i128) -> Result<()> {
        self.aggregate_cash = par
            .checked_sub(self.aggregate_shares)
            .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))?;
        Ok(())
    }
}

impl FundingCash {
    /// The balance as one bucket.
    pub fn bucket(&self) -> crate::math::share_ledger::Bucket {
        crate::math::share_ledger::Bucket {
            shares: self.shares,
            usd: self.usd_cash,
        }
    }

    /// The balance valued at one share per dollar (`shares + usd_cash`).
    /// Paths that do not take the settlement rate yet read the trader's
    /// cash through this; at par it is exactly the single cash balance the
    /// kernel works with.
    pub fn par_balance(&self) -> Result<i128> {
        self.bucket().par()
    }

    /// Stores a balance a path computed at par: the positive part as
    /// shares, the negative part as USD (`share_ledger::split_par`). The
    /// shares that move between the two parts move between the pool's
    /// `aggregate_shares` and `aggregate_cash` too, so the pool's par sum
    /// is unchanged here; the path still writes its own change to the par
    /// sum (`CashPool::set_par_aggregate`), as it wrote `aggregate_cash`.
    pub fn set_par_balance(&mut self, pool: &mut CashPool, balance: i128) -> Result<()> {
        let overflow = || error!(crate::errors::VegaError::MathOverflow);
        let next = crate::math::share_ledger::split_par(balance);
        let moved = next.shares.checked_sub(self.shares).ok_or_else(overflow)?;
        pool.aggregate_shares = pool
            .aggregate_shares
            .checked_add(moved)
            .ok_or_else(overflow)?;
        pool.aggregate_cash = pool
            .aggregate_cash
            .checked_sub(moved)
            .ok_or_else(overflow)?;
        self.shares = next.shares;
        self.usd_cash = next.usd;
        Ok(())
    }

    /// Writes a bucket a rate-aware path computed, moving the change of
    /// each part into the pool's matching aggregate (`aggregate_shares`,
    /// `aggregate_cash`), so both sums stay exact at any rate. The bucket
    /// must have a stored shape (`Bucket::check`).
    pub fn set_bucket(
        &mut self,
        pool: &mut CashPool,
        next: crate::math::share_ledger::Bucket,
    ) -> Result<()> {
        let overflow = || error!(crate::errors::VegaError::MathOverflow);
        let next = next.check()?;
        let shares = next.shares.checked_sub(self.shares).ok_or_else(overflow)?;
        let usd = next.usd.checked_sub(self.usd_cash).ok_or_else(overflow)?;
        let aggregate_shares = pool
            .aggregate_shares
            .checked_add(shares)
            .ok_or_else(overflow)?;
        // The pool's shares are a sum of non-negative balances: below zero
        // the pool is corrupted.
        require!(
            aggregate_shares >= 0,
            crate::errors::SettlementRateError::UnsplitBalance
        );
        pool.aggregate_cash = pool.aggregate_cash.checked_add(usd).ok_or_else(overflow)?;
        pool.aggregate_shares = aggregate_shares;
        self.shares = next.shares;
        self.usd_cash = next.usd;
        Ok(())
    }

    /// Writes a bucket without touching the pool: for a path that computes
    /// the pool's totals from the same buckets itself and writes them with
    /// `CashPool::store_totals` (the fills and the claim, which convert
    /// several balances at one rate). The bucket must have a stored shape.
    pub fn store_bucket(&mut self, next: crate::math::share_ledger::Bucket) -> Result<()> {
        let next = next.check()?;
        self.shares = next.shares;
        self.usd_cash = next.usd;
        Ok(())
    }

    /// Advances `health_seq` after a change that can worsen this account's
    /// health, invalidating any snapshot taken before it. Checked: a wrapped
    /// counter could make an old snapshot match again.
    pub fn bump_health_seq(&mut self) -> Result<()> {
        self.health_seq = self
            .health_seq
            .checked_add(1)
            .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))?;
        Ok(())
    }

    /// Records a health-improving quote credit (cash units). It does not
    /// bump `health_seq`, so credits can never stall a liquidation.
    pub fn add_quote_credit(&mut self, cash_units: u128) -> Result<()> {
        self.quote_credit_total = self
            .quote_credit_total
            .checked_add(cash_units)
            .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))?;
        Ok(())
    }

    /// Records health a forced-lot purchase removed beyond its payment
    /// (cash units). It does not bump `health_seq`.
    pub fn add_quote_debit(&mut self, cash_units: u128) -> Result<()> {
        self.quote_debit_total = self
            .quote_debit_total
            .checked_add(cash_units)
            .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))?;
        Ok(())
    }

    /// Records a health-improving collateral credit (cash units).
    pub fn add_collateral_credit(&mut self, cash_units: u128) -> Result<()> {
        self.collateral_credit_total = self
            .collateral_credit_total
            .checked_add(cash_units)
            .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))?;
        Ok(())
    }

    /// The `i`-th `adl_taken` record.
    pub fn adl_record(&self, i: usize) -> AdlTaken {
        let r = &self.adl_taken[i];
        AdlTaken {
            market_index: u16::from_le_bytes([r[0], r[1]]),
            amount: u64::from_le_bytes([r[2], r[3], r[4], r[5], r[6], r[7], r[8], r[9]]),
        }
    }

    fn set_adl_record(&mut self, i: usize, t: AdlTaken) {
        let t = if t.amount == 0 { AdlTaken::default() } else { t };
        let r = &mut self.adl_taken[i];
        r[..2].copy_from_slice(&t.market_index.to_le_bytes());
        r[2..].copy_from_slice(&t.amount.to_le_bytes());
    }

    /// The record holding loss ADL taken in `market_index`, if any.
    fn adl_slot(&self, market_index: u16) -> Option<usize> {
        (0..MAX_ADL_TAKEN).find(|&i| {
            let t = self.adl_record(i);
            t.amount > 0 && t.market_index == market_index
        })
    }

    /// Loss ADL taken from this account's position in `market_index` (atoms).
    pub fn adl_taken_in(&self, market_index: u16) -> u64 {
        self.adl_slot(market_index).map_or(0, |i| self.adl_record(i).amount)
    }

    /// Loss ADL taken from this account's positions, all markets.
    #[cfg(any(test, feature = "integration-tests"))]
    pub fn adl_taken_total(&self) -> u128 {
        (0..MAX_ADL_TAKEN).map(|i| u128::from(self.adl_record(i).amount)).sum()
    }

    /// Records `amount` more loss ADL taken from the position in
    /// `market_index`. An account holds at most `MAX_ADL_TAKEN` positions and
    /// a record is freed when its position closes, so a free record always
    /// exists; a full list is a broken invariant (`MathOverflow`).
    pub fn add_adl_taken(&mut self, market_index: u16, amount: u64) -> Result<()> {
        let overflow = || error!(crate::errors::VegaError::MathOverflow);
        let i = match self.adl_slot(market_index) {
            Some(i) => i,
            None => (0..MAX_ADL_TAKEN)
                .find(|&i| self.adl_record(i).amount == 0)
                .ok_or_else(overflow)?,
        };
        let total = self.adl_record(i).amount.checked_add(amount).ok_or_else(overflow)?;
        self.set_adl_record(
            i,
            AdlTaken {
                market_index,
                amount: total,
            },
        );
        Ok(())
    }

    /// Follows a change of the position in `market_index` from `old` to
    /// `new` (signed sizes): returns the loss ADL taken that leaves with the
    /// closed part. A reduction removes `taken × closed / old`, rounded down;
    /// a full close or a flip removes all of it; an increase or no change
    /// removes nothing.
    pub fn follow_adl_taken(&mut self, market_index: u16, old: i128, new: i128) -> Result<u64> {
        let overflow = || error!(crate::errors::VegaError::MathOverflow);
        let Some(i) = self.adl_slot(market_index) else {
            return Ok(0);
        };
        let t = self.adl_record(i);
        let removed = crate::math::liquidation::adl_taken_released(t.amount, old, new)?;
        let left = t.amount.checked_sub(removed).ok_or_else(overflow)?;
        self.set_adl_record(
            i,
            AdlTaken {
                market_index,
                amount: left,
            },
        );
        Ok(removed)
    }

    /// Ends the account's liquidation event lock at `now` (its finish or
    /// its escape), recording when (`unlocked_ts`).
    pub fn end_lock(&mut self, now: i64) {
        self.liquidation_event_seq = 0;
        self.unlocked_ts = now;
    }

    /// The latest moment a lock or hold of this account stopped blocking
    /// buyers of its held units, as of `now`: the lock's end
    /// (`unlocked_ts`) or the hold's (`hold_until_ts`), each clamped to
    /// `now` (a hold still running blocks the purchase itself).
    pub fn unblocked_ts(&self, now: i64) -> i64 {
        self.unlocked_ts.max(self.hold_until_ts).min(now)
    }

    /// Whether the pre-liquidation hold is on at `now`.
    pub fn held(&self, now: i64) -> bool {
        now < self.hold_until_ts
    }

    /// Whether the account is held or locked in a liquidation event.
    pub fn held_or_locked(&self, now: i64) -> bool {
        self.held(now) || self.liquidation_event_seq != 0
    }

    /// Refuses a trader-initiated action that would bump `health_seq` or add
    /// risk while the account is locked in a liquidation event
    /// (`EventLocked`) or held before one (`LiquidationHold`).
    pub fn require_not_held(&self, now: i64) -> Result<()> {
        require!(
            self.liquidation_event_seq == 0,
            crate::errors::LiquidationError::EventLocked
        );
        require!(
            !self.held(now),
            crate::errors::LiquidationError::LiquidationHold
        );
        Ok(())
    }

    /// Refuses a withdrawal while a liquidation fee is still owed
    /// (`LiquidationFeeOwed`): the fee is paid from the account's cash
    /// before anything leaves it.
    pub fn require_no_fee_owed(&self) -> Result<()> {
        require!(
            self.liquidation_fee_owed == 0,
            crate::errors::LiquidationRecoveryError::LiquidationFeeOwed
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests;
