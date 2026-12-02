use anchor_lang::prelude::*;

/// vega-compliance errors, codes 12000-12999. The range sits above
/// Vega's (6000-9999), vega-liquidity's (10000-10999) and vega-oracle's
/// (11000-11999), so a code seen in a transaction that touched several of
/// these programs names one program only.
///
/// Append-only: never reorder, rename or reuse a variant. `errors/tests.rs`
/// pins every code.
#[error_code(offset = 12000)]
pub enum RegistryError {
    #[msg("Signer is not the program upgrade authority")]
    UnauthorizedUpgradeAuthority, // 12000
    #[msg("Signer is not the registry admin")]
    UnauthorizedAdmin, // 12001
    #[msg("Signer is not the compliance authority")]
    UnauthorizedComplianceAuthority, // 12002
    #[msg("Signer is not the pending nominee")]
    UnauthorizedNominee, // 12003
    #[msg("No pending nominee")]
    NoPendingKey, // 12004
    #[msg("A key may hold or be nominated for one role only")]
    RoleConflict, // 12005
    #[msg("Invalid parameter")]
    InvalidParameter, // 12006
    #[msg("Restriction level is not accepted")]
    InvalidLevel, // 12007
    #[msg("Wallet cannot be restricted")]
    InvalidWallet, // 12008
    #[msg("Case ID must not be all zeros")]
    InvalidCaseId, // 12009
    #[msg("Wallet has no restriction")]
    NotRestricted, // 12010
    #[msg("Unsupported account version")]
    UnsupportedAccountVersion, // 12011
    /// `set_restriction`: an existing record naming another wallet (Anchor
    /// loads the record, so a wrong owner, discriminator or size there is
    /// Anchor's own error). `clear_restriction`, which reads the record with
    /// the shared reader: any malformed record except another layout version
    /// (12011), including a wrong owner, length or wallet.
    #[msg("Account is not this wallet's restriction record")]
    RestrictionMismatch, // 12012
    #[msg("Math overflow")]
    MathOverflow, // 12013
    #[msg("The compliance authority cannot clear its own record")]
    OwnRecord, // 12014
    #[msg("The record holds another case")]
    CaseMismatch, // 12015
    #[msg("There is no compliance authority")]
    NoComplianceAuthority, // 12016
    #[msg("Signer is not the guardian")]
    UnauthorizedGuardian, // 12017
}

#[cfg(test)]
mod tests;
