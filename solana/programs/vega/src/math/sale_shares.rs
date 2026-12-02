//! Sale proceeds in sUSDaf shares: what a buyer pays for a lot and how the
//! share atoms a sale raised pay the USD dues in their order.
//!
//! Prices, costs and dues stay USD (atoms, 10^-6 USD); buyers pay and
//! claimants receive whole sUSDaf share atoms at the instruction's one rate
//! `R` (USDaf per share × 10^9). Rounding is against the buyer and the
//! trader whose units were sold, in favour of the claimants: a buyer pays
//! `ceil(cost / R)` whole atoms (at least one for any cost), each due takes
//! `ceil(due / R)` whole atoms while the proceeds last, a due the atoms
//! left cannot pay in full takes every atom left and is credited with
//! their value rounded down (the rest stays owed, the dust stays with the
//! claimant), and the trader is paid only what is left once every due is
//! paid in full.
use crate::errors::VegaError;
use crate::math::liquidation_shares::pay_fee_atoms;
use crate::math::share_ledger;
use anchor_lang::prelude::*;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

/// The share atoms a buyer pays for a lot costing `cost_usd` USD atoms:
/// `ceil(cost / R)` rounded up to a whole atom (a cost of 0 pays 0; the
/// auction maths never prices a fill at 0).
pub fn payment_shares(cost_usd: u64, rate: u64) -> Result<u64> {
    share_ledger::fee_atoms(share_ledger::atom_units(cost_usd), rate)
}

/// One due paid out of sale proceeds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DuePart {
    /// Share atoms the due took.
    pub atoms: u64,
    /// USD atoms of the due those atoms paid: the whole due when paid in
    /// full, else their value rounded down.
    pub usd: u64,
}

/// Pays `dues` (USD atoms, in order) out of `proceeds` share atoms at
/// `rate`: each takes `ceil(due / R)` whole atoms while the proceeds last
/// (`pay_in_order_at`); the share atoms left after the dues are returned as
/// the surplus. The parts' atoms and the surplus sum to `proceeds` exactly.
#[cfg(test)]
pub fn pay_in_order<const N: usize>(
    proceeds: u64,
    dues: [u64; N],
    rate: u64,
) -> Result<([DuePart; N], u64)> {
    pay_in_order_at(proceeds, dues.map(|due| (due, rate)))
}

/// `pay_in_order` with each due at its own rate: `(due, rate)` pairs in
/// order. A due owed to the debt pool is paid at `share_ledger::DEBT_POOL_RATE` (one
/// share atom per USD atom, the pool's own unit) while every other due
/// converts at the instruction's rate.
///
/// A due the atoms left cannot pay in full takes every atom left and is
/// credited with their value rounded down to a USD atom
/// (`liquidation_shares::pay_fee_atoms`'s `collected`); the rest of it stays
/// owed, no later due is paid and the surplus is 0. At a rate below one the
/// atom or two whose value the due could not be credited with stay with
/// that claimant (dust stays with the claimant, never with the trader while
/// a due is owed). At a rate of one or more `ceil(collected / R)` is every
/// atom left, so nothing changes there.
pub fn pay_in_order_at<const N: usize>(
    proceeds: u64,
    dues: [(u64, u64); N],
) -> Result<([DuePart; N], u64)> {
    let mut parts = [DuePart::default(); N];
    let mut left = proceeds;
    for (part, (due, rate)) in parts.iter_mut().zip(dues) {
        let (atoms, usd) = pay_fee_atoms(due, left, rate)?;
        if usd < due {
            *part = DuePart { atoms: left, usd };
            left = 0;
            break;
        }
        *part = DuePart { atoms, usd };
        left = left.checked_sub(atoms).ok_or_else(overflow)?;
    }
    Ok((parts, left))
}

/// The USD value (atoms, rounded down) of `atoms` share atoms at `rate`.
pub use share_ledger::atoms_value;

/// Whole share atoms of a normalise's `shares_debited` (cash units), rounded
/// up and capped at `paid`: the share atoms of a credited payment that a
/// USD loss took.
pub fn debited_atoms(shares_debited: u128, paid: u64) -> Result<u64> {
    let atoms = u64::try_from(shares_debited.div_ceil(share_ledger::ATOM))
        .map_err(|_| overflow())?;
    Ok(atoms.min(paid))
}

#[cfg(test)]
mod tests;
