//! Whether a trader's pending loss needs a collateral sale now: the cover's
//! own classification (`cover_pending_loss::judge_cover`) run on the current
//! state without moving anything, from the accounts the cover reads. Shared
//! by the forced open and by the liquidation key's cancels, so the three can
//! never disagree with the cover.
//!
//! The market triples are read only when the classification needs a health
//! read (the reassessment's test, or the maintenance read while the sale
//! switch is off). A caller may leave them out; a health read then refuses
//! (`CollateralSetIncomplete`) instead of guessing. A caller may instead
//! pass the trader's fresh `HealthSnapshot`, which a health read then uses
//! as the cover does inside a liquidation event.
use crate::{
    errors::CollateralError,
    instructions::debt::cover_outcome::CoverOutcome,
    instructions::debt::cover_pending_loss::{judge_cover, line_margin, snapshot_margin, CoverView},
    instructions::debt::debt_margin::{self, atoms_to_cash},
    math::clearing_funding::FundingCashState,
    state::{
        funding::{FundingCash, FundingCompartmentCarry, CashPool, FundingPortfolio},
        FundingCollateral, FundingSettlement, ProtocolConfig, TraderAccount, VegaState,
    },
};
use anchor_lang::prelude::*;

/// The accounts the classification reads, each already bound to this root,
/// pool and trader by the caller (the consent at its canonical address).
pub(crate) struct SaleTrigger<'a, 'info> {
    pub(crate) root: &'a Account<'info, VegaState>,
    pub(crate) config: &'a ProtocolConfig,
    pub(crate) pool: &'a Account<'info, CashPool>,
    pub(crate) trader: &'a Account<'info, TraderAccount>,
    pub(crate) settlement: &'a FundingSettlement,
    pub(crate) cash: &'a FundingCash,
    pub(crate) portfolio: &'a Account<'info, FundingPortfolio>,
    pub(crate) carry: Option<&'a FundingCompartmentCarry>,
    pub(crate) collateral: &'a FundingCollateral,
    pub(crate) consent: &'a AccountInfo<'info>,
    pub(crate) liquidity_config: &'a AccountInfo<'info>,
    pub(crate) debt_pool: &'a AccountInfo<'info>,
    pub(crate) borrow_record: &'a AccountInfo<'info>,
    pub(crate) caller: Pubkey,
    /// The caller's settlement rate: the trader's cash is read at it.
    pub(crate) rate: u64,
    /// The trader's own fresh `HealthSnapshot` and its equity now (exact
    /// units, `event_steps::snapshot_equity` at `rate`), when the caller
    /// reads health from it instead of the market triples and collateral
    /// pairs; `None`: read the accounts.
    pub(crate) snapshot: Option<(&'a crate::state::SnapshotData, i128)>,
}

/// The classification and what the line owes now.
pub(crate) struct SaleVerdict {
    /// `None` when the cover would still move value first (net the own
    /// gain, draw from the reservation, grow the line).
    pub(crate) outcome: Option<CoverOutcome>,
    /// Principal, interest and fee, cash units; 0 with no record.
    pub(crate) debt: u128,
}

impl SaleVerdict {
    /// The atoms a sale is for now: `SaleRequired`'s `sale`, else 0.
    pub(crate) fn sale(&self) -> u64 {
        match self.outcome {
            Some(CoverOutcome::SaleRequired { sale, .. }) => sale,
            _ => 0,
        }
    }
}

/// Where the market triples end and the pairs the classification reads
/// end, given `len` accounts of triples and pairs: the triples are all
/// present (`3 · positions`) or all left out; `pairs` is what the caller
/// passes after them. `CollateralSetIncomplete` for any other count.
pub(crate) fn split_health(len: usize, positions: usize, pairs: usize) -> Result<(usize, bool)> {
    let markets = 3 * positions;
    if len == markets + pairs {
        Ok((markets, false))
    } else if positions > 0 && len == pairs {
        Ok((0, true))
    } else {
        err!(CollateralError::CollateralSetIncomplete)
    }
}

impl<'info> SaleTrigger<'_, 'info> {
    /// The classification on the current state. `health` is the market
    /// triples (unless `markets_omitted`) followed by every held mint's pair
    /// while collateral counts for margin (none otherwise), as the cover
    /// takes them.
    #[inline(never)]
    pub(crate) fn judge(
        &self,
        health: &[AccountInfo<'info>],
        markets_omitted: bool,
        now: i64,
    ) -> Result<SaleVerdict> {
        let root = self.root.key();
        let pool = self.pool.key();
        let trader = self.trader.key();
        let line = Box::new(debt_margin::load_line_accounts(
            &self.root.settlement_mint,
            &trader,
            &self.caller,
            self.liquidity_config,
            self.debt_pool,
            self.borrow_record,
        )?);
        let consent = debt_margin::load_consent(self.consent, &root, &trader, &self.trader.owner)?;
        let mut view = CoverView {
            root,
            pool,
            trader,
            settlement_mint: self.root.settlement_mint,
            debt_pool: self.debt_pool.key(),
            // The soft pause never stops a liquidation stage: inside an
            // event (the hand-off of a loss the line cannot cover) it is
            // not a reason to defer.
            soft_paused: self.root.paused && self.cash.liquidation_event_seq == 0,
            config: self.config,
            portfolio: self.portfolio,
            collateral: self.collateral,
            vaults: None,
            markets_omitted,
            snapshot: self.snapshot.map(|(d, _)| d),
            snapshot_credit: 0,
        };
        let cash = FundingCashState {
            cash_numerator: self.cash.bucket().view(self.rate)?,
            remainder: self.cash.carry,
        };
        if let Some((d, equity)) = self.snapshot {
            let now_read = snapshot_margin(d, cash, &line_margin(&view, &line, 0, now)?)?;
            view.snapshot_credit = equity
                .checked_sub(now_read.equity)
                .ok_or_else(|| error!(crate::errors::VegaError::MathOverflow))?;
        }
        let outcome = judge_cover(
            &view,
            health,
            self.carry,
            &line,
            consent.as_ref(),
            cash,
            self.settlement.pending_gain()?,
            now,
        )?;
        let debt = match line.record.as_ref() {
            None => 0,
            Some(r) => atoms_to_cash(debt_margin::current_owed(&line.config, &line.pool, r, now)?)?,
        };
        Ok(SaleVerdict { outcome, debt })
    }
}

#[cfg(test)]
mod tests;
