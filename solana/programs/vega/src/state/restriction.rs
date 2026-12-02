//! A wallet's entry in the Vega compliance program, the one compliance list.
//!
//! The Vega compliance program (`VEGA_COMPLIANCE_PROGRAM_ID`, built into this
//! program) keeps one record per restricted wallet at its PDA
//! `["restriction", wallet]`; no record means no restriction. Vega never
//! writes it and never calls the registry: every instruction a customer
//! wallet signs takes that address as a read-only account and refuses the
//! wallet when a record is there. Settler, keeper and liquidation paths read
//! nothing, so a restriction never stops a fill, a cover, a liquidation or an
//! ADL step.
use crate::constants::VEGA_COMPLIANCE_PROGRAM_ID;
use crate::errors::ComplianceError;
use anchor_lang::prelude::*;
use vega_compliance_reader::{read_restriction, AccountView, RESTRICTION_SEED};

/// The address of `wallet`'s record under the built-in registry. Derived here
/// on every read, never taken from a client or a stored bump.
pub fn restriction_address(wallet: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(
        &[RESTRICTION_SEED, wallet.as_ref()],
        &VEGA_COMPLIANCE_PROGRAM_ID,
    )
    .0
}

/// Refuses `wallet` unless `record` is its registry address and holds no
/// record.
///
/// An address with no account (system-owned, no data) passes, whatever its
/// lamports: only the Vega compliance program can allocate its own PDA, so anyone
/// funding the address changes nothing. Any other account fails closed:
/// another address, or an account there that is not a well-formed record of
/// this wallet (owner, length, discriminator, version, wallet, level, case
/// ID), is `RestrictionBinding`, so a wrong account or a changed registry
/// layout never lets a restricted wallet through. A well-formed record of
/// any level, including one this build does not know, is `WalletRestricted`.
pub fn require_unrestricted(record: &AccountInfo, wallet: &Pubkey) -> Result<()> {
    let data = record.try_borrow_data()?;
    check(
        record.key,
        record.owner,
        &data,
        wallet,
        &restriction_address(wallet),
    )
}

/// Whether the registry restricts `wallet`, for a path that lets a
/// restricted wallet through under a further condition. The account is
/// bound exactly as in [`require_unrestricted`]: a wrong or malformed
/// account is `RestrictionBinding`, never "unrestricted".
pub fn is_restricted(record: &AccountInfo, wallet: &Pubkey) -> Result<bool> {
    let data = record.try_borrow_data()?;
    restricted(
        record.key,
        record.owner,
        &data,
        wallet,
        &restriction_address(wallet),
    )
}

/// [`require_unrestricted`] on the account's parts, against `expected`, the
/// wallet's derived address.
fn check(
    key: &Pubkey,
    owner: &Pubkey,
    data: &[u8],
    wallet: &Pubkey,
    expected: &Pubkey,
) -> Result<()> {
    require!(
        !restricted(key, owner, data, wallet, expected)?,
        ComplianceError::WalletRestricted
    );
    Ok(())
}

/// The record's status, or `RestrictionBinding` for anything that is not the
/// wallet's well-formed record or its empty address.
fn restricted(
    key: &Pubkey,
    owner: &Pubkey,
    data: &[u8],
    wallet: &Pubkey,
    expected: &Pubkey,
) -> Result<bool> {
    let status = read_restriction(
        AccountView {
            key: &key.to_bytes(),
            owner: &owner.to_bytes(),
            data,
        },
        &expected.to_bytes(),
        &wallet.to_bytes(),
        &VEGA_COMPLIANCE_PROGRAM_ID.to_bytes(),
    )
    .map_err(|_| error!(ComplianceError::RestrictionBinding))?;
    Ok(status.is_restricted())
}

#[cfg(test)]
mod tests;
