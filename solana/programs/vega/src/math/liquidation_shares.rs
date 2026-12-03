//! USD dues of the liquidation paths paid in sUSDaf share atoms.
//!
//! Every due on these paths (a liquidation fee, the fee owed, a trading loss
//! the insurance fund pays) is counted in USD; the tokens that pay it are
//! sUSDaf shares, moved in whole atoms. The insurance budget and the fund's
//! balance are share atoms. These functions keep the two apart: each takes
//! USD and share amounts as separate, named parameters and converts at the
//! instruction's one rate `R` (USDaf per share × 10^9).
//!
//! Units: USD dues and values are cash-scale numerators (USD / 10^12) or USD
//! atoms (USD / 10^6) as each parameter says; shares are cash-scale
//! numerators (one atom is `BASE_SCALE` units) or whole share atoms.
//!
//! Rounding is against the payer and in favour of the pool: a payer pays
//! `ceil(due / R)` whole atoms; when it cannot, what it can pay is valued
//! rounding down.
use crate::clearing::BASE_SCALE;
use crate::errors::VegaError;
use crate::math::share_ledger::{self, Bucket};
use anchor_lang::prelude::*;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

/// What paying a USD due in shares moved: whole share atoms, and the USD
/// (cash units) they paid.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DuePayment {
    /// Whole share atoms the payer gives.
    pub atoms: u64,
    /// The USD of the due they pay (cash units): the whole due when the
    /// payer pays all of `ceil(due / R)`, else the atoms' value rounded
    /// down, never above the due.
    pub usd: u128,
}

/// Pays `due` (USD, cash units) with at most `cap_atoms` whole share atoms
/// at `rate`: `ceil(due / R)` rounded up to a whole atom when the cap allows
/// (the due is then paid in full and the sub-atom excess stays with the
/// payee), else the cap, which pays its value rounded down. A due below one
/// atom costs one atom. Nothing due or nothing to pay with pays nothing.
/// Used for the liquidation fee and the fee owed (the trader pays the
/// fund) and for the insurance payment (the fund pays the trader's loss;
/// the cap is the event's budget left and the fund's balance).
pub fn pay_due(due: u128, cap_atoms: u64, rate: u64) -> Result<DuePayment> {
    if due == 0 || cap_atoms == 0 {
        return Ok(DuePayment::default());
    }
    let full = share_ledger::fee_atoms(due, rate)?;
    if full <= cap_atoms {
        return Ok(DuePayment {
            atoms: full,
            usd: due,
        });
    }
    let value = share_ledger::atoms_value_floor(cap_atoms, rate)?;
    Ok(DuePayment {
        atoms: cap_atoms,
        usd: value.min(due),
    })
}

/// A USD fee of `due_atoms` (USD atoms) paid with at most `cap_atoms` whole
/// share atoms at `rate`: `(atoms, collected)`, the share atoms paid and
/// the USD atoms they pay. In full, `ceil(due / R)` whole atoms for the
/// whole due; capped, the atoms' value rounded down to a USD atom is
/// collected and only the whole atoms that pay it, `ceil(collected / R)`,
/// move (at a rate below one a capped payment would otherwise give atoms
/// worth more than it collects), and nothing moves when that value is
/// below one USD atom.
pub fn pay_fee_atoms(due_atoms: u64, cap_atoms: u64, rate: u64) -> Result<(u64, u64)> {
    let pay = pay_due(share_ledger::atom_units(due_atoms), cap_atoms, rate)?;
    let collected = share_ledger::whole_atoms(pay.usd)?;
    if collected == 0 {
        return Ok((0, 0));
    }
    if collected == due_atoms {
        return Ok((pay.atoms, collected));
    }
    let needed = share_ledger::fee_atoms(share_ledger::atom_units(collected), rate)?;
    Ok((needed.min(pay.atoms), collected))
}

/// The USD value (atoms, rounded down) of what an event's insurance budget
/// has left: `floor((budget − spent) × R)`. `budget` and `spent` are share
/// atoms; the allowance past bankruptcy and the reservation check compare
/// USD with this. More spent than budgeted is `MathOverflow` (a payment is
/// always capped by what is left).
pub fn budget_left_usd(budget: u64, spent: u64, rate: u64) -> Result<u64> {
    let left = budget.checked_sub(spent).ok_or_else(overflow)?;
    share_ledger::atoms_value(left, rate)
}

/// What a trader can pay a liquidation fee with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FeeFree {
    /// Free value, USD atoms rounded down: the bucket's value at `R` with
    /// carry, less the locked shares' value (rounded up) and the line's
    /// debt. A fee is collected only up to this.
    pub usd_atoms: u64,
    /// Whole share atoms outside the locked proceeds: the most the fee may
    /// take, so a fee never spends shares held for a sale's repayment.
    pub cap_atoms: u64,
}

/// The free value and the payable share atoms of a bucket (`shares`,
/// `usd`, cash units; `carry`, USD / 10^18) with `locked_atoms` share
/// atoms held as sale proceeds and `debt_atoms` USD atoms owed to the
/// credit line, at `rate`. Rounded against the trader. A bucket of a shape
/// no write produces is `UnsplitBalance`.
pub fn fee_free(
    shares: i128,
    usd: i128,
    carry: i128,
    locked_atoms: u64,
    debt_atoms: u64,
    rate: u64,
) -> Result<FeeFree> {
    let bucket = Bucket { shares, usd }.check()?;
    let scale = BASE_SCALE;
    let cash_exact = bucket
        .view(rate)?
        .checked_mul(scale)
        .and_then(|v| v.checked_add(carry))
        .ok_or_else(overflow)?;
    let locked_units = share_ledger::atom_units(locked_atoms);
    let locked_value = share_ledger::atoms_value_ceil(locked_atoms, rate)?;
    let debt_value = share_ledger::atom_units(debt_atoms);
    let held_exact = i128::try_from(locked_value.checked_add(debt_value).ok_or_else(overflow)?)
        .map_err(|_| overflow())?
        .checked_mul(scale)
        .ok_or_else(overflow)?;
    let free = cash_exact.checked_sub(held_exact).ok_or_else(overflow)?;
    let atom_exact = scale.checked_mul(scale).ok_or_else(overflow)?;
    let usd_atoms = if free <= 0 {
        0
    } else {
        u64::try_from(free / atom_exact).map_err(|_| overflow())?
    };
    let unlocked = shares
        .checked_sub(i128::try_from(locked_units).map_err(|_| overflow())?)
        .ok_or_else(overflow)?;
    let cap_atoms = if unlocked <= 0 {
        0
    } else {
        u64::try_from(unlocked / scale).map_err(|_| overflow())?
    };
    Ok(FeeFree {
        usd_atoms,
        cap_atoms,
    })
}

#[cfg(test)]
mod tests;
