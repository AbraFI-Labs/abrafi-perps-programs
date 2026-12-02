//! The trader's cross balance on the protective paths (liquidation stages,
//! insurance, ADL, the finish, the fee owed, the escape), read and written
//! at the instruction's one settlement rate `R`.
//!
//! Reads value the bucket at `R` (`usd + floor(shares × R)`, against the
//! trader). USD writes apply the change to the bucket and normalise it at
//! `R` (`FundingCash::set_bucket` moves each part's change into the pool's
//! matching aggregate). Token moves change shares one for one: a payment
//! out of the trader's shares debits them and the custody mirror together;
//! a payment in that clears a USD loss raises the mirror by the atoms
//! received and the bucket by the USD cleared, so any excess stays free in
//! the pool, never a claim.
use crate::{
    clearing::BASE_SCALE,
    errors::VegaError,
    instructions::settlement::clearing_funding_isolated as compartments,
    math::{clearing_funding::FundingCashState, share_ledger::Normalised},
    state::{
        funding::{CashPool, FundingCash},
        VaultLedger,
    },
};
use anchor_lang::prelude::*;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

/// The cross cash a USD path works with: the bucket valued at `rate`, with
/// its carry.
pub(crate) fn usd_state(cash: &FundingCash, rate: u64) -> Result<FundingCashState> {
    Ok(FundingCashState {
        cash_numerator: cash.bucket().view(rate)?,
        remainder: cash.carry,
    })
}

/// The live cross cash at `rate`, exact units.
pub(crate) fn live_cash_exact(cash: &FundingCash, rate: u64) -> Result<i128> {
    compartments::exact(usd_state(cash, rate)?)
}

/// The live pending loss at `rate`, USD atoms rounded up: a loss is
/// negative cash once the shares are counted.
pub(crate) fn pending_loss_atoms(cash: &FundingCash, rate: u64) -> Result<u64> {
    loss_atoms(live_cash_exact(cash, rate)?)
}

/// The pending loss with the shares valued at 0 (no reading), USD atoms
/// rounded up: the USD part and the carry alone, never below the loss at
/// any rate.
pub(crate) fn pending_loss_atoms_without_shares(cash: &FundingCash) -> Result<u64> {
    loss_atoms(compartments::exact(FundingCashState {
        cash_numerator: cash.usd_cash,
        remainder: cash.carry,
    })?)
}

/// The loss in live cash (exact units), USD atoms rounded up.
fn loss_atoms(live: i128) -> Result<u64> {
    let atom_exact = BASE_SCALE
        .unsigned_abs()
        .checked_mul(BASE_SCALE.unsigned_abs())
        .ok_or_else(overflow)?;
    u64::try_from(live.min(0).unsigned_abs().div_ceil(atom_exact)).map_err(|_| overflow())
}

/// Applies a USD change (`delta`, cash units) to the trader's bucket and
/// normalises it at `rate`.
pub(crate) fn apply_usd(
    cash: &mut FundingCash,
    pool: &mut CashPool,
    delta: i128,
    rate: u64,
) -> Result<Normalised> {
    let (next, normalised) = cash.bucket().apply(delta, rate)?;
    cash.set_bucket(pool, next)?;
    Ok(normalised)
}

/// Writes the USD cash a path computed from `usd_state(cash, rate)`: the
/// difference from that view is applied and normalised at `rate`.
pub(crate) fn write_usd(
    cash: &mut FundingCash,
    pool: &mut CashPool,
    cash_numerator: i128,
    rate: u64,
) -> Result<Normalised> {
    let delta = cash_numerator
        .checked_sub(cash.bucket().view(rate)?)
        .ok_or_else(overflow)?;
    apply_usd(cash, pool, delta, rate)
}

/// `atoms` whole share atoms leave the trader's shares and Vega's custody
/// mirror together (a fee paid out of the vault). More than the bucket
/// holds is `ClearingError::Health`; the callers cap it first.
pub(crate) fn debit_share_atoms(
    cash: &mut FundingCash,
    pool: &mut CashPool,
    ledger: &mut VaultLedger,
    atoms: u64,
) -> Result<()> {
    let units = i128::from(atoms)
        .checked_mul(BASE_SCALE)
        .ok_or_else(overflow)?;
    let next = cash.bucket().debit_shares(units)?;
    cash.set_bucket(pool, next)?;
    ledger.total_deposited = ledger
        .total_deposited
        .checked_sub(atoms)
        .ok_or_else(overflow)?;
    ledger.total_claimed = ledger
        .total_claimed
        .checked_sub(atoms)
        .ok_or_else(overflow)?;
    Ok(())
}

/// `atoms` whole share atoms entered Vega's vault to clear `usd` (cash
/// units) of the trader's USD loss: the mirror rises by the atoms, the
/// bucket by the USD (normalised at `rate`). The value of the atoms above
/// `usd` stays free in the pool.
pub(crate) fn credit_usd_from_custody(
    cash: &mut FundingCash,
    pool: &mut CashPool,
    ledger: &mut VaultLedger,
    atoms: u64,
    usd: u128,
    rate: u64,
) -> Result<Normalised> {
    ledger.total_deposited = ledger
        .total_deposited
        .checked_add(atoms)
        .ok_or_else(overflow)?;
    ledger.total_claimed = ledger
        .total_claimed
        .checked_add(atoms)
        .ok_or_else(overflow)?;
    apply_usd(
        cash,
        pool,
        i128::try_from(usd).map_err(|_| overflow())?,
        rate,
    )
}

/// After the credits of a protective step for a trader that had a pending
/// loss (`had_loss`) and now has no USD loss left: a negative carry beside
/// it (under one cash unit, 10^-18 USD each) is cleared into the pool's
/// aggregate carry, the pool absorbing the dust. Paying it as one more
/// cash unit would normalise to no share at a rate above one (or to a
/// share at a rate below one), so without this the sub-unit would read as
/// one atom of pending loss forever.
pub(crate) fn clear_settled_carry(
    cash: &mut FundingCash,
    pool: &mut CashPool,
    had_loss: bool,
) -> Result<()> {
    if !had_loss || cash.usd_cash < 0 || cash.carry >= 0 {
        return Ok(());
    }
    pool.aggregate_carry = pool
        .aggregate_carry
        .checked_sub(cash.carry)
        .ok_or_else(overflow)?;
    cash.carry = 0;
    Ok(())
}

/// `atoms` whole share atoms entered Vega's vault as the trader's own (a
/// sale's proceeds): the custody mirror rises by the atoms and the bucket
/// by the same shares, then normalises at `rate`, so a USD loss is absorbed
/// at `ceil(L / R)` shares and what is left stays as the trader's shares. A
/// loss cleared in full takes its sub-unit negative carry with it
/// (`clear_settled_carry`).
#[cfg(any(feature = "borrow-auction", test))]
pub(crate) fn credit_shares_from_custody(
    cash: &mut FundingCash,
    pool: &mut CashPool,
    ledger: &mut VaultLedger,
    atoms: u64,
    rate: u64,
) -> Result<Normalised> {
    let had_loss = live_cash_exact(cash, rate)? < 0;
    ledger.total_deposited = ledger
        .total_deposited
        .checked_add(atoms)
        .ok_or_else(overflow)?;
    ledger.total_claimed = ledger
        .total_claimed
        .checked_add(atoms)
        .ok_or_else(overflow)?;
    let units = i128::from(atoms)
        .checked_mul(BASE_SCALE)
        .ok_or_else(overflow)?;
    let (next, normalised) = cash.bucket().credit_shares(units)?.normalise(rate)?;
    cash.set_bucket(pool, next)?;
    clear_settled_carry(cash, pool, had_loss)?;
    Ok(normalised)
}

/// Normalises the trader's bucket at `rate` (a USD loss beside shares, the
/// shape a deposit leaves while the rate is Broken, is absorbed) before a
/// path that pays out of its shares, or in the settler's reconcile; a loss
/// cleared in full takes its sub-unit negative carry with it
/// (`clear_settled_carry`).
pub(crate) fn normalise_bucket(
    cash: &mut FundingCash,
    pool: &mut CashPool,
    rate: u64,
) -> Result<Normalised> {
    let had_loss = live_cash_exact(cash, rate)? < 0;
    let (next, normalised) = cash.bucket().normalise(rate)?;
    cash.set_bucket(pool, next)?;
    clear_settled_carry(cash, pool, had_loss)?;
    Ok(normalised)
}

/// `normalise_bucket` in a step that writes the event snapshot `d` after
/// it. A normalisation that changes the bucket is a write measured at
/// `rate`, so the snapshot is first rebased at `rate` (every share it
/// valued, the absorbed ones included, at the rate they were absorbed at),
/// then takes the bucket's value change at `rate` (the rounding of the
/// absorbed shares, against the trader) into its equity and `cash_at`, and
/// values the shares left. Returns whether the bucket changed; when it did
/// not, the snapshot is untouched.
#[cfg(any(feature = "borrow-auction", test))]
pub(crate) fn normalise_into_snapshot(
    d: &mut crate::state::SnapshotData,
    cash: &mut FundingCash,
    pool: &mut CashPool,
    rate: u64,
) -> Result<bool> {
    let held = (cash.shares, cash.usd_cash, cash.carry);
    let before = live_cash_exact(cash, rate)?;
    normalise_bucket(cash, pool, rate)?;
    if (cash.shares, cash.usd_cash, cash.carry) == held {
        return Ok(false);
    }
    let change = live_cash_exact(cash, rate)?
        .checked_sub(before)
        .ok_or_else(overflow)?;
    d.rebase_rate(rate)?;
    d.equity = d.equity.checked_add(change).ok_or_else(overflow)?;
    d.cash_at = d.cash_at.checked_add(change).ok_or_else(overflow)?;
    d.shares_at = cash.shares;
    Ok(true)
}

/// The named accounts of a context for its duplicate check, without the
/// rate group's sUSDaf mint: that key repeats the context's settlement mint
/// by design (the rate reader binds it to the root's settlement mint).
pub(crate) fn without_rate_mint<'info>(
    mut named: Vec<AccountInfo<'info>>,
    rate: &crate::instructions::settlement::rate_accounts::SettlementRateAccounts<'info>,
) -> Vec<AccountInfo<'info>> {
    let mint = rate.susdaf_mint.key();
    if let Some(i) = named.iter().rposition(|x| x.key() == mint) {
        named.remove(i);
    }
    named
}

#[cfg(test)]
mod tests;
