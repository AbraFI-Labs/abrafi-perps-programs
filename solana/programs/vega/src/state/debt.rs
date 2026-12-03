//! A trader's standing consent to its debt-pool credit line.
//!
//! The trader's owner signs it once: the authorized limit A is the most the
//! line may ever draw in total (cumulative principal, not principal plus
//! interest, and never restored by repayment). Vega mirrors A into the
//! trader's vega-liquidity line record in the same instruction, so draws
//! during settlement need no signature. The owner may give it an expiry; from
//! that second on it lends nothing, exactly as if no consent were set. It
//! cannot be revoked; the owner can only replace it with another limit above
//! zero that still covers what the line has consumed and holds reserved.
use anchor_lang::prelude::*;

pub use crate::constants::BORROW_CONSENT_SEED;
/// Layout version of `BorrowConsent`; 0 means not yet written. Bump it on
/// any layout change once consents exist on a deployed root.
pub const BORROW_CONSENT_VERSION: u8 = 4;

#[account]
#[derive(InitSpace, Debug, PartialEq, Eq)]
pub struct BorrowConsent {
    /// `BORROW_CONSENT_VERSION`.
    pub version: u8,
    /// Canonical bump of `["borrow_consent", vega_state, trader_account]`.
    pub bump: u8,
    /// The protocol root; the first seed after the prefix.
    pub vega_state: Pubkey,
    /// The trader the consent is for; the second seed.
    pub trader_account: Pubkey,
    /// The owner who signed it (the trader account's owner).
    pub owner: Pubkey,
    /// A: the most the line may draw in total, cumulative principal in
    /// USDaf atoms. Never 0.
    pub authorized_limit: u64,
    /// When the owner last set it.
    pub updated_ts: i64,
    /// Unix second from which the consent no longer allows a borrow; 0 means
    /// it never expires.
    pub expires_ts: i64,
    /// Raised by one on every write; the line record keeps the value Vega
    /// last wrote, so a reserve or draw bound to an older consent is refused.
    pub seq: u64,
    /// The cash pool (one epoch of the root's USDaf pool) the line
    /// belongs to; default until the first reservation or draw binds it.
    /// The debt marker lives on that pool's collateral list, so a line used
    /// from two pools would be invisible to the margin checks of one of
    /// them: while the line owes or holds anything, another pool's reserve
    /// and release are refused (`LinePoolMismatch`) and its cover draws
    /// nothing (`Deferred { LineOtherPool }`). An empty line (nothing owed,
    /// nothing reserved) moves to the next pool that reserves or draws on
    /// it. A new consent keeps it.
    pub cash_pool: Pubkey,
}

impl BorrowConsent {
    pub const LEN: usize = 8 + Self::INIT_SPACE;

    /// Whether the consent has expired at `now_ts`: the expiry second itself
    /// no longer allows a borrow.
    pub fn expired(&self, now_ts: i64) -> bool {
        self.expires_ts != 0 && now_ts >= self.expires_ts
    }

    /// Whether `pool` may use the line: it is unbound or bound to `pool`.
    pub fn allows_pool(&self, pool: &Pubkey) -> bool {
        self.cash_pool == Pubkey::default() || self.cash_pool == *pool
    }

    /// Binds the line to `pool`; returns whether that changed anything.
    /// The caller has checked that `pool` may use it (`allows_pool`, or the
    /// line is empty).
    pub fn bind_pool(&mut self, pool: &Pubkey) -> bool {
        if self.cash_pool == *pool {
            return false;
        }
        self.cash_pool = *pool;
        true
    }
}

#[cfg(test)]
mod tests;
