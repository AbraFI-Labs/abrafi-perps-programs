//! Clearing-domain pool and cash account types and their deposit error codes.
//! No instruction creates or writes these accounts; the types stay published
//! in the IDL and their error codes stay reserved.
use anchor_lang::prelude::*;

pub const CLEARING_ACCOUNTING_VERSION: u8 = 1;
pub use crate::constants::CLEARING_CASH_SEED;
pub use crate::constants::CLEARING_POOL_SEED;

#[account]
pub struct ClearingPool {
    pub version: u8,
    pub vega_state: Pubkey,
    pub quote_mint: Pubkey,
    pub vault_ledger: Pubkey,
    pub vault_token_account: Pubkey,
    /// Signed quote numerator, denominator BASE_SCALE. Not native collateral.
    pub aggregate_cash: i128,
    pub bump: u8,
}

#[account]
pub struct ClearingCash {
    pub version: u8,
    pub pool: Pubkey,
    pub trader_account: Pubkey,
    /// Signed quote numerator, denominator BASE_SCALE.
    pub cash: i128,
    pub bump: u8,
}

#[error_code(offset = 7000)]
pub enum ClearingDepositError {
    #[msg("Unsupported clearing accounting version")]
    Version,
    #[msg("Clearing account binding mismatch")]
    Binding,
    /// No longer returned: the trader account no longer holds the retired
    /// per-account margin fields this refused when non-zero. Kept so later
    /// codes keep their numbers.
    #[msg("Legacy claims or history require explicit migration")]
    LegacyHistory,
    #[msg("Only initialized six-decimal canonical quote at fixed par is admitted")]
    CanonicalQuote,
}
