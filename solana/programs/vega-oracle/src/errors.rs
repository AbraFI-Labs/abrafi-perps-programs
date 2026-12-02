use anchor_lang::prelude::*;

/// vega-oracle errors, codes 11000-11999. The range sits above Vega's ranges
/// (6000-9599) and vega-liquidity's (10000-10999), so a code seen in a
/// transaction that touched several of these programs names one program only.
///
/// Append-only: never reorder, rename or reuse a variant. `errors/tests.rs`
/// pins every code.
#[error_code(offset = 11000)]
pub enum OracleError {
    #[msg("Signer is not the program upgrade authority")]
    UnauthorizedUpgradeAuthority, // 11000
    #[msg("Signer is not the oracle admin")]
    UnauthorizedOracleAdmin, // 11001
    #[msg("Signer is not the pending nominee")]
    UnauthorizedNominee, // 11002
    #[msg("No pending admin")]
    NoPendingAdmin, // 11003
    #[msg("Signer is not the feed publisher")]
    UnauthorizedPublisher, // 11004
    #[msg("Timestamp does not increase")]
    StalePublish, // 11005
    #[msg("Invalid parameter")]
    InvalidParameter, // 11006
    #[msg("Price step exceeds the feed's step bound")]
    DeviationTooLarge, // 11007
    #[msg("Math overflow")]
    MathOverflow, // 11008
    #[msg("Unsupported account version")]
    UnsupportedAccountVersion, // 11009
    #[msg("Exponent differs from the feed's exponent")]
    ExpoMismatch, // 11010
    #[msg("Nomination was made before the last admin rotation")]
    StaleNomination, // 11011
    #[msg("A feed publisher cannot be the oracle admin")]
    PublisherIsAdmin, // 11012
    #[msg("Premium hour is not after the newest hour written")]
    PremiumHourNotAfterLast, // 11013
    #[msg("Publish time is too far ahead of the cluster clock")]
    PublishInFuture, // 11014
}

#[cfg(test)]
mod tests;
