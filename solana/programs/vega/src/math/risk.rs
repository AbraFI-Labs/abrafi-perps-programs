//! Protocol-wide notional caps checked by the funded fill path
//! (`instructions/settlement/clearing_funding_fill.rs`). A cap of 0 means
//! unlimited.

use crate::errors::VegaError;
use anchor_lang::prelude::*;

/// Check a per-user notional cap. `cap == 0` => unlimited (always ok).
/// `existing_notional` is the trader's current total position notional;
/// `added_notional` is the notional this fill would ADD. Rejects with
/// `PerUserCapExceeded` if the resulting total would exceed `cap`.
pub fn check_per_user_cap(existing_notional: u64, added_notional: u64, cap: u64) -> Result<()> {
    if cap == 0 {
        return Ok(());
    }
    let projected = (existing_notional as u128)
        .checked_add(added_notional as u128)
        .ok_or(error!(VegaError::MathOverflow))?;
    require!(projected <= cap as u128, VegaError::PerUserCapExceeded);
    Ok(())
}

/// Check the global OI cap. `cap == 0` => unlimited. `current_total_oi` is the
/// protocol-wide total notional before this fill; `added_notional` is what this
/// fill adds. Rejects with `GlobalOiCapExceeded` if the new total would exceed
/// `cap`.
pub fn check_global_oi_cap(current_total_oi: u64, added_notional: u64, cap: u64) -> Result<()> {
    if cap == 0 {
        return Ok(());
    }
    let projected = (current_total_oi as u128)
        .checked_add(added_notional as u128)
        .ok_or(error!(VegaError::MathOverflow))?;
    require!(projected <= cap as u128, VegaError::GlobalOiCapExceeded);
    Ok(())
}

#[cfg(test)]
mod tests;
