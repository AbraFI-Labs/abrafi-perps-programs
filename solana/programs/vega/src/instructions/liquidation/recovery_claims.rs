//! The event's `HeldClaim` once the backing of its recovered collateral was
//! released (`release_recovered_backing`). Each later step of the event
//! that pays toward the trader's loss or writes its loan off adds to it, so
//! a later sale of any of the held units pays every claimant from one
//! shared account (`held_sale_waterfall`):
//! - `apply_liquidation_insurance`: what the fund pays (`insurance_owed`);
//! - `loss_adl`: what the winners' profit covers (`adl_owed`);
//! - `record_liquidation_lender_loss`: the loan written off (`lender_owed`,
//!   `lender_loss_share`).
//!
//! After a release the held claim is the step's last remaining account,
//! writable; before a release there is none.
use crate::{
    errors::LiquidationRecoveryError,
    state::{HeldClaim, LiquidationEvent, HELD_CLAIM_SEED, HELD_CLAIM_VERSION},
};
use anchor_lang::prelude::*;

/// How many accounts the step takes for the held claim: one after a
/// release, none before.
pub(crate) fn held_claim_accounts(event: &LiquidationEvent) -> usize {
    usize::from(event.released())
}

/// Loads the event's held claim from `accounts`: after a release exactly
/// one account, writable, owned by Vega, at the claim's canonical address
/// with the stored bump, this version, and bound to the trader, the pool
/// and the event (`HeldClaimMismatch` otherwise); before a release,
/// `accounts` must be empty (`HeldClaimMismatch`).
#[inline(never)]
pub(crate) fn load_held_claim<'a, 'info>(
    accounts: &'a [AccountInfo<'info>],
    event: &LiquidationEvent,
    trader: &Pubkey,
    pool: &Pubkey,
) -> Result<Option<(&'a AccountInfo<'info>, HeldClaim)>> {
    if !event.released() {
        require!(
            accounts.is_empty(),
            LiquidationRecoveryError::HeldClaimMismatch
        );
        return Ok(None);
    }
    let [ai] = accounts else {
        return err!(LiquidationRecoveryError::HeldClaimMismatch);
    };
    require!(
        *ai.owner == crate::ID && ai.is_writable,
        LiquidationRecoveryError::HeldClaimMismatch
    );
    let claim = HeldClaim::try_deserialize(&mut ai.try_borrow_data()?.as_ref())
        .map_err(|_| error!(LiquidationRecoveryError::HeldClaimMismatch))?;
    let key = Pubkey::create_program_address(
        &[
            HELD_CLAIM_SEED,
            pool.as_ref(),
            trader.as_ref(),
            &event.event_seq.to_le_bytes(),
            &[claim.bump],
        ],
        &crate::ID,
    )
    .map_err(|_| error!(LiquidationRecoveryError::HeldClaimMismatch))?;
    require!(
        ai.key() == key
            && claim.version == HELD_CLAIM_VERSION
            && claim.trader_account == *trader
            && claim.pool == *pool
            && claim.event_seq == event.event_seq,
        LiquidationRecoveryError::HeldClaimMismatch
    );
    Ok(Some((ai, claim)))
}

/// Writes the held claim back over the account it was read from.
pub(crate) fn store_held_claim(ai: &AccountInfo, claim: &HeldClaim) -> Result<()> {
    let mut out = ai.try_borrow_mut_data()?;
    let mut w: &mut [u8] = &mut out[..];
    claim.try_serialize(&mut w)
}

// Built on the restore's test events (the full build's).
#[cfg(all(test, feature = "borrow-auction"))]
mod tests;
