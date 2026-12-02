//! The insurance fund of one cash pool: an sUSDaf vault owned by a
//! data-less authority PDA, and the ledger of what entered and left it.
//! It pays only trading losses still unpaid after the trader's cash, line and
//! collateral, within each event's budget; the config authority may withdraw
//! only what no open event's budget holds, and only to the fee wallet.
use crate::errors::{LiquidationError, VegaError};
use anchor_lang::prelude::*;

pub use crate::constants::{
    INSURANCE_FUND_AUTHORITY_SEED, INSURANCE_FUND_SEED, INSURANCE_FUND_VAULT_SEED,
};

pub const INSURANCE_FUND_VERSION: u8 = 1;

#[account]
pub struct InsuranceFund {
    pub version: u8,
    pub bump: u8,
    /// Bump of the data-less vault authority `[INSURANCE_FUND_AUTHORITY_SEED, pool]`.
    pub authority_bump: u8,
    pub pool: Pubkey,
    pub mint: Pubkey,
    pub vault: Pubkey,
    /// What the ledger says the vault holds for the fund, in sUSDaf share
    /// atoms, as every money field of the fund (`min_enable_balance`
    /// included): the fund is custody, so it holds shares and never
    /// converts; a payment converts the USD loss it pays at the rate.
    pub balance_tracked: u64,
    pub fees_received_total: u64,
    pub sale_fees_received_total: u64,
    pub contributions_total: u64,
    pub paid_total: u64,
    pub withdrawn_total: u64,
    /// Upper bound of one event's budget as a share of the balance.
    pub max_event_share_bps: u16,
    /// Σ unspent budgets of open events; withdrawals stay above it.
    pub open_budget_total: u64,
    pub enabled: bool,
    /// The balance the fund needs before liquidation may be enabled; 0 =
    /// unset, which keeps liquidation off.
    pub min_enable_balance: u64,
    pub revision: u64,
    /// Payments and loss-ADL covers of liquidation events paid back into the
    /// fund by a sale of the event's restored collateral (share atoms).
    pub repaid_total: u64,
}

impl InsuranceFund {
    pub const LEN: usize = 8 + 1 + 1 + 1 + 32 * 3 + 8 * 6 + 2 + 8 + 1 + 8 + 8 + 8;

    /// Whether liquidation may be enabled against this fund: enabled, a
    /// non-zero maximum share, a set minimum, and at least that balance.
    /// The policy's own share is checked by the caller.
    pub fn ready(&self) -> bool {
        self.enabled
            && self.max_event_share_bps > 0
            && self.min_enable_balance > 0
            && self.balance_tracked >= self.min_enable_balance
    }

    /// What a withdrawal may take: the balance less every open budget and
    /// less `keep` (the minimum balance while liquidation is enabled).
    pub fn surplus(&self, keep: u64) -> u64 {
        self.balance_tracked
            .saturating_sub(self.open_budget_total)
            .saturating_sub(keep)
    }

    /// Records a contribution the vault measurably received.
    pub fn credit_contribution(&mut self, received: u64) -> Result<()> {
        require!(received > 0, LiquidationError::PolicyValueInvalid);
        let balance = add(self.balance_tracked, received)?;
        let contributions = add(self.contributions_total, received)?;
        let revision = add(self.revision, 1)?;
        self.balance_tracked = balance;
        self.contributions_total = contributions;
        self.revision = revision;
        Ok(())
    }

    /// Records a per-fill liquidation fee the vault measurably received.
    pub fn credit_fee(&mut self, received: u64) -> Result<()> {
        require!(received > 0, LiquidationError::PolicyValueInvalid);
        let balance = add(self.balance_tracked, received)?;
        let fees = add(self.fees_received_total, received)?;
        let revision = add(self.revision, 1)?;
        self.balance_tracked = balance;
        self.fees_received_total = fees;
        self.revision = revision;
        Ok(())
    }

    /// Records a forced sale's liquidation fee the vault measurably received.
    pub fn credit_sale_fee(&mut self, received: u64) -> Result<()> {
        require!(received > 0, LiquidationError::PolicyValueInvalid);
        let balance = add(self.balance_tracked, received)?;
        let fees = add(self.sale_fees_received_total, received)?;
        let revision = add(self.revision, 1)?;
        self.balance_tracked = balance;
        self.sale_fees_received_total = fees;
        self.revision = revision;
        Ok(())
    }

    /// Records what a liquidation lot paid back into the vault, measured,
    /// for an event's insurance payments or its loss-ADL cover. It does not
    /// reopen the event's budget: what the event spent stays spent.
    pub fn credit_repayment(&mut self, received: u64) -> Result<()> {
        require!(received > 0, LiquidationError::PolicyValueInvalid);
        let balance = add(self.balance_tracked, received)?;
        let repaid = add(self.repaid_total, received)?;
        let revision = add(self.revision, 1)?;
        self.balance_tracked = balance;
        self.repaid_total = repaid;
        self.revision = revision;
        Ok(())
    }

    /// Records an insurance payment of `amount` to an event's trading loss:
    /// it leaves the balance and the open budgets (it was part of an open
    /// event's budget) and is counted as paid. Refused above either
    /// (`MathOverflow`: a payment is sized within both by the caller).
    pub fn debit_payment(&mut self, amount: u64) -> Result<()> {
        require!(amount > 0, LiquidationError::PolicyValueInvalid);
        let overflow = || error!(VegaError::MathOverflow);
        let balance = self.balance_tracked.checked_sub(amount).ok_or_else(overflow)?;
        let open = self.open_budget_total.checked_sub(amount).ok_or_else(overflow)?;
        let paid = add(self.paid_total, amount)?;
        let revision = add(self.revision, 1)?;
        self.balance_tracked = balance;
        self.open_budget_total = open;
        self.paid_total = paid;
        self.revision = revision;
        Ok(())
    }

    /// Records a surplus withdrawal of `amount`, refused above the surplus
    /// that leaves `keep` in the fund.
    pub fn debit_withdrawal(&mut self, amount: u64, keep: u64) -> Result<()> {
        require!(amount > 0, LiquidationError::PolicyValueInvalid);
        require!(
            amount <= self.surplus(keep),
            LiquidationError::InsuranceSurplusLocked
        );
        let balance = self
            .balance_tracked
            .checked_sub(amount)
            .ok_or_else(|| error!(VegaError::MathOverflow))?;
        let withdrawn = add(self.withdrawn_total, amount)?;
        let revision = add(self.revision, 1)?;
        self.balance_tracked = balance;
        self.withdrawn_total = withdrawn;
        self.revision = revision;
        Ok(())
    }
}

fn add(a: u64, b: u64) -> Result<u64> {
    a.checked_add(b)
        .ok_or_else(|| error!(VegaError::MathOverflow))
}

#[cfg(test)]
mod tests;
