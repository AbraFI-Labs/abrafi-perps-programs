//! One open liquidation of a trader account (one per account). State only:
//! the instructions that open and drive it come with begin (later batches).
use crate::state::health_snapshot::{SnapshotData, MAX_SNAPSHOT_MARKETS};
use anchor_lang::prelude::*;

pub use crate::constants::LIQUIDATION_EVENT_SEED;

pub const LIQUIDATION_EVENT_VERSION: u8 = 4;
/// Open forced lots one event tracks.
pub const MAX_EVENT_LOTS: usize = 8;
/// `EventMarket::demand_slot` while the event has no demand record (the
/// side's table was full when it joined; it still fills, without a fair share).
pub const NO_DEMAND_SLOT: u8 = u8::MAX;

/// The canonical event address of a trader account and its bump:
/// `[LIQUIDATION_EVENT_SEED, trader_account]`.
pub fn liquidation_event_address(trader_account: &Pubkey) -> (Pubkey, u8) {
    Pubkey::find_program_address(&[LIQUIDATION_EVENT_SEED, trader_account.as_ref()], &crate::ID)
}

/// `LiquidationEvent::cover_outcome`: no cover since the last fill.
pub const COVER_NONE: u8 = 0;
/// The loss was covered (or there was none).
pub const COVER_SETTLED: u8 = 1;
/// Left pending because the debt pool is short of cash: never a sale.
pub const COVER_POOL_SHORT: u8 = 2;
/// Left pending for a deferral (paused path, dust, unusable price): never a sale.
pub const COVER_DEFERRED: u8 = 3;
/// The line cannot grow to cover what is left: a sale may cover it.
pub const COVER_SALE_REQUIRED: u8 = 4;

/// `LiquidationEvent::recovery_released`: the recovered collateral still
/// backs the event (or there is none).
pub const RECOVERY_NOT_RELEASED: u8 = 0;
/// The backing was released while recovered collateral backed part of the
/// pending loss: that loss moved to the insurance stage.
pub const RECOVERY_RELEASED_BACKED: u8 = 1;
/// The backing was released with no loss backed (the loss paid, or the
/// units unvalued): the event keeps its stage.
pub const RECOVERY_RELEASED_UNBACKED: u8 = 2;

/// Event stages. Append-only: the Borsh tag is the variant index.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum LiquidationStage {
    #[default]
    Reduce,
    Repay,
    Sale,
    Insurance,
    LossAdl,
    LenderLoss,
    Closed,
}

/// What started the event. Append-only.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum LiquidationTrigger {
    #[default]
    Margin,
    LoanHealth,
}

/// The event's state in one market.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct EventMarket {
    pub market: Pubkey,
    /// 0 = long (closes into bids), 1 = short.
    pub side: u8,
    pub start_size: u64,
    pub remaining: u64,
    /// The shared round's `round_seq` when the event joined.
    pub joined_round_seq: u64,
    pub demand_counted: bool,
    pub released: bool,
    pub closed_by_adl: bool,
    pub demand_slot: u8,
    /// Position-ADL order in this market: within the ranking window
    /// `last_adl_window`, the next pick must have a lower score, or an equal
    /// score and a higher key; a new window starts the ranking afresh.
    pub last_adl_score: u128,
    pub last_adl_key: Pubkey,
    pub last_adl_window: i64,
    /// The newest keeper-signed liquidation order filled in this market and
    /// its filled size so far: an older `order_id` can never fill again, and
    /// each fill must state the stored size as its prior (replay guard).
    pub order_id: u64,
    pub order_filled: u64,
}

impl EventMarket {
    pub const LEN: usize = 32 + 1 + 8 * 3 + 1 * 4 + 16 + 32 + 8 + 8 * 2;
}

/// The last loss-ADL pick in one market of an event: the next winner there
/// must rank after it (a lower score, or an equal score and a higher key).
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct AdlMark {
    pub market: Pubkey,
    pub score: u128,
    pub trader_account: Pubkey,
    /// The ranking window of the pick: the order holds within it only.
    pub window: i64,
}

impl AdlMark {
    pub const LEN: usize = 32 + 16 + 32 + 8;
}

/// One open forced lot of the event.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct EventLot {
    pub lot: Pubkey,
    pub mint: Pubkey,
}

/// Money moved or owed inside the event: USD atoms, except the `*_shares`
/// fields (sUSDaf share atoms).
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct EventTotals {
    pub losses_realized: u64,
    pub own_gain_applied: u64,
    pub cash_applied: u64,
    pub line_drawn: u64,
    pub loan_repaid: u64,
    pub loan_deficit: u64,
    pub fees_nominal: u64,
    pub fees_accrued: u64,
    pub fees_junior: u64,
    pub fees_waived: u64,
    pub sale_proceeds: u64,
    pub sale_fees: u64,
    pub insurance_paid: u64,
    pub loss_adl_taken: u64,
    pub lender_loss_recorded: u64,
    pub residual: u64,
    /// Of `lender_loss_recorded`, what the sale of restored collateral has
    /// paid back into the debt pool.
    pub lender_loss_recovered: u64,
    /// The loss recovered collateral backed when that backing was released
    /// to the insurance fund (`release_recovered_backing`).
    pub backing_released: u64,
    /// From the release on, every insurance payment of the event, those
    /// before the release included, less what the event's own liquidation
    /// lots paid back before it (`insurance_repaid`): what the event's
    /// `HeldClaim` recorded as owed to the fund (`insurance_owed` plus what
    /// a held sale repaid).
    pub released_insured: u64,
    /// From the release on, the written-off loan the `HeldClaim` follows
    /// (its `lender_loss_share`).
    pub lender_claim_released: u64,
    /// From the release on, every loss-ADL cover of the event, less what
    /// the event's own lots paid back before it (`adl_repaid`): what the
    /// `HeldClaim` recorded as owed back to the fund for it.
    pub released_adl: u64,
    /// Of `insurance_paid`, what a liquidation lot of restored collateral
    /// has paid back into the insurance fund.
    pub insurance_repaid: u64,
    /// Of `loss_adl_taken`, what a liquidation lot of restored collateral
    /// has paid into the insurance fund for the cover (the winners' profit
    /// stood in for the fund).
    pub adl_repaid: u64,
    /// Share atoms the insurance fund moved into Vega's vault for the event
    /// (`insurance_paid` is the USD loss they cleared).
    pub insurance_paid_shares: u64,
    /// Share atoms of liquidation fee the finish moved to the fund
    /// (`EventTotals` keeps the fee itself in USD).
    pub fees_collected_shares: u64,
    /// Share atoms buyers paid for the event's liquidation lots
    /// (`sale_proceeds` is their USD cost).
    pub sale_proceeds_shares: u64,
}

impl EventTotals {
    pub const LEN: usize = 8 * 26;

    /// The written-off loan a sale of the event's collateral still pays
    /// back to the debt pool (USDaf atoms).
    pub fn lender_loss_unrecovered(&self) -> u64 {
        self.lender_loss_recorded.saturating_sub(self.lender_loss_recovered)
    }

    /// What the insurance fund paid on the event and no sale of the event's
    /// collateral has paid back yet (USDaf atoms).
    pub fn insurance_unrepaid(&self) -> u64 {
        self.insurance_paid.saturating_sub(self.insurance_repaid)
    }

    /// What loss ADL covered on the event and no sale of the event's
    /// collateral has paid into the insurance fund yet (USDaf atoms).
    pub fn adl_unrepaid(&self) -> u64 {
        self.loss_adl_taken.saturating_sub(self.adl_repaid)
    }

    /// Whether the event's recovered units are held for the insurance fund
    /// and loss ADL: they paid something not yet paid back, and no loss is
    /// pending (`pending_loss`, USDaf atoms) that a liquidation lot of the
    /// units would sell for. A restore is then refused (`ClaimedUnitsHeld`)
    /// and a release takes a sellable mint too. With a loss still pending
    /// the units may go back to Sale instead: the lot pays the loss and then
    /// the fund (`insurance_unrepaid`, `adl_unrepaid`) before any surplus.
    pub fn units_held_for_claims(&self, pending_loss: u64) -> bool {
        pending_loss == 0 && (self.insurance_unrepaid() > 0 || self.adl_unrepaid() > 0)
    }
}

/// What the open forced lot still has to pay after the pending loss
/// (written when the lot opens, lowered by each purchase, cleared when the
/// lot ends), and when a purchase last ran (USDaf atoms; seconds).
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct EventSale {
    /// The part of the loan the lot sells for.
    pub loan_due: u64,
    /// The sale liquidation fee, to the insurance fund.
    pub liquidation_fee_due: u64,
    /// The auction fee, to the debt pool.
    pub auction_fee_due: u64,
    /// The last forced-lot purchase; 0 = none. A haircut credit read from a
    /// snapshot completed at or before it no longer reflects what is held.
    pub last_sale_ts: i64,
    /// From when the liquidation key may cancel the open lot (`Expired`):
    /// twice its auction market's ramp after the opening.
    pub lot_expires_ts: i64,
    /// The loan part a purchase raised while vega-liquidity's liquidation
    /// repayment path was closed: held in the trader's cash as locked
    /// proceeds until `apply_locked_proceeds` repays it.
    pub loan_locked: u64,
    /// The auction fee owed to the debt pool on the same terms.
    pub auction_fee_locked: u64,
    /// The loan the debt pool wrote off for the event that the lot pays
    /// back after the loss, the loan part, both fees and the insurance
    /// repayment (collateral restored after the write-off).
    pub lender_loss_due: u64,
    /// What the insurance fund paid on the event and the lot pays back into
    /// it (`EventTotals::insurance_unrepaid` at the opening): after the
    /// fees, before the written-off loan.
    pub insurance_due: u64,
    /// What loss ADL covered on the event and the lot pays into the
    /// insurance fund (`EventTotals::adl_unrepaid` at the opening): after
    /// the written-off loan, before any surplus.
    pub adl_due: u64,
}

impl EventSale {
    pub const LEN: usize = 8 * 10;

    /// Proceeds of the open lot held for a repayment.
    pub fn locked(&self) -> bool {
        self.loan_locked > 0 || self.auction_fee_locked > 0
    }
}

#[account]
pub struct LiquidationEvent {
    pub version: u8,
    pub bump: u8,
    pub trader_account: Pubkey,
    pub pool: Pubkey,
    pub policy_revision: u64,
    pub event_seq: u64,
    pub opened_slot: u64,
    pub opened_ts: i64,
    pub payer: Pubkey,
    pub stage: LiquidationStage,
    pub trigger: LiquidationTrigger,
    pub last_fill_slot: u64,
    pub last_cover_slot: u64,
    pub last_progress_ts: i64,
    /// Begin values (atoms or exact units as the snapshot gives them).
    pub target: u128,
    pub pending_loss: u64,
    pub insurance_balance: u64,
    pub loan_value: u64,
    pub borrow_limit: u64,
    /// The insurance budget reserved for the event and what it paid, in
    /// sUSDaf share atoms (the fund holds shares); a rate change moves only
    /// their USD value.
    pub budget: u64,
    pub spent: u64,
    /// Insurance a fill past the bankruptcy price reserved, USD atoms:
    /// compared with the budget's USD value at the fill's rate.
    pub reserved_past_bankruptcy: u64,
    /// At most `MAX_SNAPSHOT_MARKETS` markets and `MAX_EVENT_LOTS` open
    /// lots; vectors, deserialized on the heap.
    pub markets: Vec<EventMarket>,
    pub lots: Vec<EventLot>,
    pub totals: EventTotals,
    pub snapshot: SnapshotData,
    /// The last cover's outcome (`COVER_*`); `COVER_NONE` until one ran
    /// after the event's last fill.
    pub cover_outcome: u8,
    /// A leftover-cash repayment of the loan ran since the event's last
    /// fill; every fill delta clears it.
    pub repaid_since_fill: bool,
    /// The open forced lot's dues and the last purchase.
    pub sale: EventSale,
    /// Held mints the event can no longer sell (no auction market, a market
    /// disabled, a feed silent for a lot's life, or a lot that expired
    /// without a sale). The Sale exits treat
    /// collateral of these mints as gone. At most `MAX_SNAPSHOT_MINTS`, the
    /// most mints a funding collateral list takes.
    pub unsellable_mints: Vec<Pubkey>,
    /// Unsellable mints whose units were moved to their recovery vault as far
    /// as the event's obligations needed (`recover_unsellable_collateral`):
    /// the units the trader still holds of them are its own surplus and no
    /// longer keep the event at Sale. At most `MAX_SNAPSHOT_MINTS`.
    pub recovered_mints: Vec<Pubkey>,
    /// Haircut-or-discount value (USDaf atoms, rounded down) of every unit
    /// the event moved to recovery, all mints together: each recovery
    /// covers only what the event still owes beyond it.
    pub recovered_value: u64,
    /// The mint whose liquidation lots last ended their life unsold, and how
    /// many did so one after another (reset by a lot of it that sold).
    pub unsold_mint: Pubkey,
    pub unsold_lots: u8,
    /// Loss ADL's order per winner market: the last pick in each market the
    /// event took profit from. Winners may hold any policy market, not only
    /// the event's own, so this is a list of its own; a market is listed
    /// once, so it never holds more than the policy's markets.
    pub loss_adl_marks: Vec<AdlMark>,
    /// Set when the event closed as a hand-off (Reduce → Closed with
    /// positions open and a loss only a sale can cover): under the soft pause
    /// its finish waits for the uncovered-loss lot.
    pub hand_off: bool,
    /// Recovery records of the event that still back it: holding units with
    /// no claimant (`RecoveredCollateral::backing`). Each must leave through
    /// a restore or the release before the event can end
    /// (`RecoveredUnitsBacking`).
    pub backing_records: u8,
    /// Whether the backing was released, and how (`RECOVERY_*`).
    pub recovery_released: u8,
}

impl LiquidationEvent {
    pub const LEN: usize = 8
        + 1 + 1 + 32 + 32 + 8 + 8 + 8 + 8 + 32 // binding
        + 1 + 1 + 8 + 8 + 8 // stage
        + 16 + 8 * 7 // begin values, insurance
        + 4 + EventMarket::LEN * MAX_SNAPSHOT_MARKETS
        + 4 + 64 * MAX_EVENT_LOTS
        + EventTotals::LEN
        + SnapshotData::LEN
        + 1 // cover outcome
        + 1 // repaid since the last fill
        + EventSale::LEN
        + 4 + 32 * crate::state::health_snapshot::MAX_SNAPSHOT_MINTS
        + 4 + 32 * crate::state::health_snapshot::MAX_SNAPSHOT_MINTS
        + 8 + 32 + 1 // recovered value, unsold streak
        + 4 + AdlMark::LEN * crate::state::liquidation_policy::MAX_POLICY_MARKETS
        + 1 // hand-off
        + 1 + 1; // backing records, recovery released

    /// Whether `mint` was recorded as one the event can no longer sell.
    pub fn unsellable(&self, mint: &Pubkey) -> bool {
        self.unsellable_mints.contains(mint)
    }

    /// Records `mint` as unsellable (once). A trader holds at most
    /// `MAX_SNAPSHOT_MINTS` mints, so the list never outgrows its space.
    pub fn record_unsellable(&mut self, mint: Pubkey) -> Result<()> {
        if !self.unsellable(&mint) {
            require!(
                self.unsellable_mints.len() < crate::state::health_snapshot::MAX_SNAPSHOT_MINTS,
                crate::errors::VegaError::MathOverflow
            );
            self.unsellable_mints.push(mint);
        }
        Ok(())
    }

    /// The last loss-ADL pick in `market` within ranking window `window`,
    /// if any (a pick of an earlier window no longer orders the next).
    pub fn loss_adl_mark(&self, market: &Pubkey, window: i64) -> Option<crate::math::liquidation::AdlRank> {
        self.loss_adl_marks
            .iter()
            .find(|m| m.market == *market && m.window == window)
            .map(|m| crate::math::liquidation::AdlRank {
                score: m.score,
                trader_account: m.trader_account,
            })
    }

    /// Records `rank` as the last loss-ADL pick in `market`. Refused
    /// (`MathOverflow`) past the policy's market count, which a market listed
    /// once cannot reach.
    pub fn set_loss_adl_mark(&mut self, market: Pubkey, rank: crate::math::liquidation::AdlRank, window: i64) -> Result<()> {
        let mark = AdlMark {
            market,
            score: rank.score,
            trader_account: rank.trader_account,
            window,
        };
        match self.loss_adl_marks.iter_mut().find(|m| m.market == market) {
            Some(m) => *m = mark,
            None => {
                require!(
                    self.loss_adl_marks.len() < crate::state::liquidation_policy::MAX_POLICY_MARKETS,
                    crate::errors::VegaError::MathOverflow
                );
                self.loss_adl_marks.push(mark);
            }
        }
        Ok(())
    }

    /// Whether the event's recovered collateral backing was released.
    pub fn released(&self) -> bool {
        self.recovery_released != RECOVERY_NOT_RELEASED
    }

    /// Of `amount` the insurance fund paid or loss ADL covered, what the
    /// event's `HeldClaim` records as owed: all of it after a release (of
    /// either kind), none before (the release itself counts what was paid
    /// until then).
    pub fn toward_released_claims(&self, amount: u64) -> u64 {
        if self.released() {
            amount
        } else {
            0
        }
    }

    /// Whether `mint`'s units were recovered for the event's obligations.
    pub fn recovered(&self, mint: &Pubkey) -> bool {
        self.recovered_mints.contains(mint)
    }

    /// Records `mint` as recovered (once); bounded as `record_unsellable`.
    pub fn record_recovered(&mut self, mint: Pubkey) -> Result<()> {
        if !self.recovered(&mint) {
            require!(
                self.recovered_mints.len() < crate::state::health_snapshot::MAX_SNAPSHOT_MINTS,
                crate::errors::VegaError::MathOverflow
            );
            self.recovered_mints.push(mint);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
