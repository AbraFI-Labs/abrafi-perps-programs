//! Collateral the liquidation could not sell, held by the protocol.
//!
//! When a liquidation event records a mint as unsellable (no auction market,
//! a disabled market, a feed silent too long, or a lot that lived its whole
//! life without a sale), the trader's units of it are moved out of Vega's
//! collateral vault into the mint's recovery vault
//! (`recover_unsellable_collateral`) before the event may write the loan off
//! or ask the insurance fund for the loss. The trader never keeps collateral
//! while someone else takes its loss.
//!
//! Every recovered unit has an exit, and the event cannot end while a unit
//! has none (`LiquidationEvent::backing_records`, `RecoveredUnitsBacking`):
//! - the mint sells again, or the trader owes nothing: the units go back to
//!   the trader's collateral (`restore_recovered_collateral`), and the event
//!   goes back to Sale if the trader still owes anything;
//! - the mint stays unsellable through the hold: the backing is released
//!   (`release_recovered_backing`), every record holding units names the
//!   insurance fund its first claimant, and the event's one `HeldClaim`
//!   records what is owed out of the held units, all records together.
//!
//! The claims are kept per event, not per record: records may sell for more
//! or less than they were valued at (or have no value at all), so a split
//! per record would let one record's proceeds reach the trader while another
//! record's claimants are still short. Every later sale of any of the
//! event's held units pays the shared amounts down in the order of
//! `held_sale_waterfall`; the trader is paid only once they are all used up.
//!
//! Records and the held claim outlive their event, so a held sale works
//! from them alone once the event closed: the liquidation key opens a Dutch
//! sale on one record (`open_held_sale`, the curve snapshotted into the
//! record), any buyer buys from it (`buy_held_collateral`, the proceeds
//! paid down the claim in the waterfall's order in the same instruction),
//! the key cancels it while the mint cannot sell (`cancel_held_sale`), and
//! once nothing is owed the rest of the units go back to the trader
//! (`return_held_collateral`). When every record is empty anyone closes the
//! claim and the records, rent back to whoever paid it (`close_held_claim`).
use anchor_lang::prelude::*;

pub use crate::constants::{
    COLLATERAL_RECOVERY_SEED, COLLATERAL_RECOVERY_VAULT_SEED, HELD_CLAIM_SEED,
    RECOVERED_COLLATERAL_SEED,
};

pub const COLLATERAL_RECOVERY_VERSION: u8 = 1;
pub const RECOVERED_COLLATERAL_VERSION: u8 = 1;
pub const HELD_CLAIM_VERSION: u8 = 2;

/// The recovery ledger of one mint: the custody mirror of its recovery
/// vault. The vault's token owner is this account's PDA, which no other
/// vault uses, so only an instruction that signs with this ledger's seeds can
/// move what it holds. `total_units` always equals the vault's balance.
#[account]
#[derive(Default, Debug, PartialEq, Eq)]
pub struct CollateralRecovery {
    pub version: u8,
    pub bump: u8,
    pub vault_bump: u8,
    pub vega_state: Pubkey,
    pub mint: Pubkey,
    /// `[COLLATERAL_RECOVERY_VAULT_SEED, this ledger]`.
    pub vault: Pubkey,
    /// The registry entry's token program (classic SPL Token).
    pub token_program: Pubkey,
    /// Raw units the vault holds now.
    pub total_units: u64,
    /// Raw units ever moved in.
    pub total_moved: u64,
}

impl CollateralRecovery {
    pub const LEN: usize = 8 + 1 + 1 + 1 + 32 * 4 + 8 * 2;

    /// Removes `units` moved out of the vault: back to the trader
    /// (`restore_recovered_collateral`, `return_held_collateral`) or to a
    /// held-sale buyer (`buy_held_collateral`).
    pub fn record_out(&mut self, units: u64) -> Result<()> {
        self.total_units = self
            .total_units
            .checked_sub(units)
            .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))?;
        Ok(())
    }

    /// Adds `units` moved into the vault.
    pub fn record_in(&mut self, units: u64) -> Result<()> {
        let overflow = || error!(crate::errors::VegaError::MathOverflow);
        self.total_units = self.total_units.checked_add(units).ok_or_else(overflow)?;
        self.total_moved = self.total_moved.checked_add(units).ok_or_else(overflow)?;
        Ok(())
    }
}

/// What one liquidation event moved of one mint into the recovery vault:
/// the claim record, which outlives the event. Closed with the event's held
/// claim once emptied (`close_held_claim`); a record of an event never
/// released stays open.
#[account]
#[derive(Default, Debug, PartialEq, Eq)]
pub struct RecoveredCollateral {
    pub version: u8,
    pub bump: u8,
    pub trader_account: Pubkey,
    pub pool: Pubkey,
    pub event_seq: u64,
    pub mint: Pubkey,
    /// Raw units moved, every move of the event summed.
    pub units: u64,
    /// The last move (unix seconds).
    pub last_ts: i64,
    /// Units of `units` moved without a usable price, valued at nothing:
    /// what the event owes was not lowered by them, so a later claim returns
    /// their surplus to the trader once a price is published.
    pub unvalued_units: u64,
    /// The value the moves added to the event's `recovered_value` (USDaf
    /// atoms, each move's value rounded down): what a restore takes back
    /// out of it.
    pub value: u64,
    /// Who claims the units first (`CLAIMANT_*`): none while they back the
    /// event's loss; the insurance fund once the backing was released, with
    /// the amounts in the event's `HeldClaim`.
    pub claimant: u8,
    /// When the units went back to the trader's collateral (0 = never).
    pub restored_ts: i64,
    /// Who paid the record's rent (the recovery's payer); gets it back when
    /// `close_held_claim` closes the record.
    pub rent_payer: Pubkey,
    /// When the held sale of the units opened (unix seconds; 0 = no sale
    /// open). The discount curve runs from it, restarted by a pause
    /// (`auction_math::curve_start`).
    pub sale_opened_ts: i64,
    /// The sale's curve, copied from the auction market and the registry
    /// entry at the opening, so a later change of either never reprices a
    /// running sale (as for a lot).
    pub sale_max_discount_bps: u16,
    pub sale_ramp_secs: u32,
    pub sale_haircut_bps: u16,
    pub sale_decimals: u8,
    /// Units held sales sold so far, and their price (USD atoms; buyers
    /// paid it in sUSDaf share atoms at each sale's rate, `HeldClaim` keeps
    /// the share side).
    pub sold_units: u64,
    pub proceeds: u64,
}

/// `RecoveredCollateral::claimant`: the units back the event's loss.
pub const CLAIMANT_NONE: u8 = 0;
/// `RecoveredCollateral::claimant`: the backing was released and the
/// event's `HeldClaim` says what is owed out of the units.
pub const CLAIMANT_INSURANCE: u8 = 1;

impl RecoveredCollateral {
    pub const LEN: usize =
        8 + 1 + 1 + 32 * 3 + 8 + 8 + 8 + 8 + 8 + 1 + 8 + 32 + 8 + 2 + 4 + 2 + 1 + 8 + 8;

    /// Whether a held sale of the units is open.
    pub fn sale_open(&self) -> bool {
        self.sale_opened_ts != 0
    }

    /// Opens a held sale at `now` on the curve given, snapshotted here.
    pub fn open_sale(
        &mut self,
        now: i64,
        max_discount_bps: u16,
        ramp_secs: u32,
        haircut_bps: u16,
        decimals: u8,
    ) {
        self.sale_opened_ts = now;
        self.sale_max_discount_bps = max_discount_bps;
        self.sale_ramp_secs = ramp_secs;
        self.sale_haircut_bps = haircut_bps;
        self.sale_decimals = decimals;
    }

    /// Clears the open sale's fields (a cancel or the return).
    pub fn clear_sale(&mut self) {
        self.sale_opened_ts = 0;
        self.sale_max_discount_bps = 0;
        self.sale_ramp_secs = 0;
        self.sale_haircut_bps = 0;
        self.sale_decimals = 0;
    }

    /// Takes `quantity` units a held sale sold for `payment` (USD) out of the
    /// record. Unvalued units go first: they lowered nothing the event
    /// owed, so the record's valued units are kept for as long as possible
    /// (the split of the units does not move money; the claim is the
    /// event's). Returns whether the record is now empty.
    pub fn sell_out(&mut self, quantity: u64, payment: u64) -> Result<bool> {
        let overflow = || error!(crate::errors::VegaError::MathOverflow);
        self.units = self.units.checked_sub(quantity).ok_or_else(overflow)?;
        self.unvalued_units = self.unvalued_units.saturating_sub(quantity).min(self.units);
        self.sold_units = self.sold_units.checked_add(quantity).ok_or_else(overflow)?;
        self.proceeds = self.proceeds.checked_add(payment).ok_or_else(overflow)?;
        if self.units == 0 {
            self.value = 0;
            self.clear_sale();
        }
        Ok(self.units == 0)
    }

    /// Whether the record still backs its event's loss: it holds units and
    /// its backing was not released.
    pub fn backing(&self) -> bool {
        self.units > 0 && self.claimant == CLAIMANT_NONE
    }

    /// Adds `value` (USDaf atoms) the latest move added to the event's
    /// `recovered_value`.
    pub fn record_value(&mut self, value: u64) -> Result<()> {
        self.value = self
            .value
            .checked_add(value)
            .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))?;
        Ok(())
    }

    /// Empties the record as its units go back to the trader at `now`;
    /// returns the units and the value they had added.
    pub fn restore_out(&mut self, now: i64) -> (u64, u64) {
        let out = (self.units, self.value);
        self.units = 0;
        self.unvalued_units = 0;
        self.value = 0;
        self.restored_ts = now;
        out
    }

    /// Adds `units` moved at `now`.
    pub fn record_in(&mut self, units: u64, now: i64) -> Result<()> {
        self.units = self
            .units
            .checked_add(units)
            .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))?;
        self.last_ts = now;
        Ok(())
    }

    /// Adds `units` moved unvalued (already counted by `record_in`).
    pub fn record_unvalued(&mut self, units: u64) -> Result<()> {
        self.unvalued_units = self
            .unvalued_units
            .checked_add(units)
            .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))?;
        Ok(())
    }
}

/// The claims on the held units of one liquidation event, all of its
/// records together, from the release of their backing on
/// (`[HELD_CLAIM_SEED, pool, trader_account, event_seq]`). Created by
/// `release_recovered_backing`, its rent paid by the liquidation key's
/// payer (`rent_payer`); closed by `close_held_claim` once every record is
/// empty.
///
/// What is owed rises only while the event is open, by exactly what the
/// event pays or writes off after the release: every insurance payment
/// (`apply_liquidation_insurance`), every loss-ADL cover (`loss_adl`) and
/// every write-off of the trader's loan (`record_liquidation_lender_loss`).
/// It falls only by a held sale (`take_sale`), which raises the matching
/// `*_repaid` by the same amount.
#[account]
#[derive(Default, Debug, PartialEq, Eq)]
pub struct HeldClaim {
    pub version: u8,
    pub bump: u8,
    pub trader_account: Pubkey,
    pub pool: Pubkey,
    pub event_seq: u64,
    /// How the backing was released (`RECOVERY_RELEASED_*`).
    pub kind: u8,
    /// When the backing was released (unix seconds).
    pub released_ts: i64,
    /// Records of the event that held units at the release, less those a
    /// held sale or the return has emptied since.
    pub records_left: u8,
    /// Records of the event that held units at the release: the claim's
    /// records, every one of which `close_held_claim` closes with it.
    pub records_created: u8,
    /// What the insurance fund paid on the event and has not been paid back
    /// (USD atoms): every payment, before the release or after, toward a
    /// loss the units backed or not.
    pub insurance_owed: u64,
    /// What the debt pool wrote off for the event and has not been paid back
    /// out of the held units (USD atoms). A sale pays the lenders no more
    /// than the trader's line record still shows written off
    /// (vega-liquidity `BorrowRecord::lender_loss_recorded`, read live).
    pub lender_owed: u64,
    /// The written-off loan the claim follows (USD atoms): what was
    /// unrecovered at the release plus every later write-off. Never falls;
    /// `lender_owed + lenders_repaid` never exceeds it.
    pub lender_loss_share: u64,
    /// What loss ADL covered on the event and the insurance fund has not
    /// taken back (USD atoms): the winners' profit stood in for the fund.
    pub adl_owed: u64,
    /// The USD dues paid back out of held sales so far, per claimant (USD
    /// atoms); each `*_owed` falls by exactly the same amount.
    pub insurance_repaid: u64,
    pub lenders_repaid: u64,
    pub adl_repaid: u64,
    /// What held sales left to the trader so far: sUSDaf share atoms (the
    /// surplus after every due; it pays no USD due).
    pub trader_paid: u64,
    /// Who paid the claim's rent (the release's payer); gets it back when
    /// `close_held_claim` closes it.
    pub rent_payer: Pubkey,
    /// The sUSDaf share atoms that paid `insurance_repaid`,
    /// `lenders_repaid` and `adl_repaid`: `ceil(due / R)` each at the sale's
    /// rate for the insurance fund's parts, one share atom per USD atom for
    /// the debt pool's (its unit until it converts at the rate).
    pub insurance_repaid_shares: u64,
    pub lenders_repaid_shares: u64,
    pub adl_repaid_shares: u64,
}

impl HeldClaim {
    pub const LEN: usize = 8 + 1 + 1 + 32 * 2 + 8 + 1 + 8 + 1 + 1 + 8 * 8 + 32 + 8 * 3;

    /// Adds an insurance payment made on the event.
    pub fn add_insurance(&mut self, atoms: u64) -> Result<()> {
        self.insurance_owed = add(self.insurance_owed, atoms)?;
        Ok(())
    }

    /// Adds what loss ADL covered on the event.
    pub fn add_adl(&mut self, atoms: u64) -> Result<()> {
        self.adl_owed = add(self.adl_owed, atoms)?;
        Ok(())
    }

    /// Adds a write-off of the trader's loan for the event.
    pub fn add_lender_loss(&mut self, atoms: u64) -> Result<()> {
        self.lender_owed = add(self.lender_owed, atoms)?;
        self.lender_loss_share = add(self.lender_loss_share, atoms)?;
        Ok(())
    }

    /// Whether nothing is owed out of the held units any more.
    pub fn settled(&self) -> bool {
        self.insurance_owed == 0 && self.lender_owed == 0 && self.adl_owed == 0
    }

    /// What a held sale still has to raise for the claimants, with the
    /// lenders' part capped at `live_lender_loss` (the trader's line record's
    /// `lender_loss_recorded`, read live, the most vega-liquidity's
    /// `recover_lender_loss` accepts), as `take_sale` caps it.
    pub fn owed_now(&self, live_lender_loss: u64) -> Result<u64> {
        add(
            add(self.insurance_owed, self.lender_owed.min(live_lender_loss))?,
            self.adl_owed,
        )
    }

    /// Splits the proceeds (`proceeds` sUSDaf share atoms) of a sale of any
    /// of the event's held units at `rate` (`held_sale_waterfall`, with
    /// `live_lender_loss` the trader's line record's `lender_loss_recorded`
    /// read at the sale) and pays the shared USD amounts down by it. The
    /// lenders' claim falls to the live figure first: vega-liquidity's
    /// `recover_lender_loss` refuses more than the record shows, so the cap
    /// guards the purchase against reverting on it.
    pub fn take_sale(
        &mut self,
        proceeds: u64,
        live_lender_loss: u64,
        rate: u64,
    ) -> Result<HeldSaleSplit> {
        self.lender_owed = self.lender_owed.min(live_lender_loss);
        let split = held_sale_waterfall(proceeds, self, rate)?;
        self.insurance_owed = sub(self.insurance_owed, split.insurance)?;
        self.lender_owed = sub(self.lender_owed, split.lenders)?;
        self.adl_owed = sub(self.adl_owed, split.adl_cover)?;
        self.insurance_repaid = add(self.insurance_repaid, split.insurance)?;
        self.lenders_repaid = add(self.lenders_repaid, split.lenders)?;
        self.adl_repaid = add(self.adl_repaid, split.adl_cover)?;
        self.insurance_repaid_shares = add(self.insurance_repaid_shares, split.insurance_atoms)?;
        self.lenders_repaid_shares = add(self.lenders_repaid_shares, split.lenders)?;
        self.adl_repaid_shares = add(self.adl_repaid_shares, split.adl_cover_atoms)?;
        self.trader_paid = add(self.trader_paid, split.trader)?;
        Ok(split)
    }

    /// One of the event's records was emptied by a held sale.
    pub fn record_emptied(&mut self) -> Result<()> {
        self.records_left = self
            .records_left
            .checked_sub(1)
            .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))?;
        Ok(())
    }
}

fn add(a: u64, b: u64) -> Result<u64> {
    a.checked_add(b)
        .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))
}

fn sub(a: u64, b: u64) -> Result<u64> {
    a.checked_sub(b)
        .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))
}

/// How the proceeds (sUSDaf share atoms) of a sale of an event's held
/// units are split. The claimants' dues are USD; `insurance`, `lenders` and
/// `adl_cover` are the USD each was paid, `*_atoms` the share atoms that
/// moved (the lenders' are the same number: the debt pool's unit until it
/// converts at the rate).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HeldSaleSplit {
    /// Back to the insurance fund for what it paid: at most
    /// `insurance_owed` (USD atoms).
    pub insurance: u64,
    /// To the debt pool: at most `lender_owed` (USD atoms = share atoms).
    pub lenders: u64,
    /// Back to the insurance fund for the loss ADL covered (`adl_owed`, USD
    /// atoms): the winners' profit stood in for the fund, so the fund takes
    /// it back rather than the trader.
    pub adl_cover: u64,
    /// Share atoms of `insurance` and `adl_cover`.
    pub insurance_atoms: u64,
    pub adl_cover_atoms: u64,
    /// What is left, to the trader: share atoms.
    pub trader: u64,
}

impl HeldSaleSplit {
    /// The share atoms the insurance fund takes.
    pub fn to_insurance(&self) -> Result<u64> {
        add(self.insurance_atoms, self.adl_cover_atoms)
    }
}

/// The order a sale of an event's held units pays in, against the event's
/// shared claims: the insurance fund up to what it paid, then the lenders
/// up to what they wrote off, then the insurance fund up to what loss ADL
/// covered, then the trader. Each due (USD) takes `ceil(due / R)` share
/// atoms at `rate` while the proceeds last (the lenders' one per USD atom,
/// the debt pool's unit); a due paid short takes every atom left and is
/// credited with their value rounded down (`sale_shares::pay_in_order_at`;
/// the atom or two it cannot be credited with stay with that claimant), so
/// the parts' atoms and the trader's sum to `proceeds`, no claim is
/// credited more than it is owed, and the trader is paid only once every
/// claim is used up.
pub fn held_sale_waterfall(proceeds: u64, claim: &HeldClaim, rate: u64) -> Result<HeldSaleSplit> {
    let ([insurance, lenders, adl_cover], trader) = crate::math::sale_shares::pay_in_order_at(
        proceeds,
        [
            (claim.insurance_owed, rate),
            (claim.lender_owed, crate::math::share_ledger::DEBT_POOL_RATE),
            (claim.adl_owed, rate),
        ],
    )?;
    Ok(HeldSaleSplit {
        insurance: insurance.usd,
        lenders: lenders.usd,
        adl_cover: adl_cover.usd,
        insurance_atoms: insurance.atoms,
        adl_cover_atoms: adl_cover.atoms,
        trader,
    })
}

#[cfg(test)]
mod tests;
