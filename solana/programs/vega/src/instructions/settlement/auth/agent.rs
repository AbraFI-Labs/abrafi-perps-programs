//! Agent-wallet delegation ("settle without a wallet connected").
//!
//! A user signs ONCE with their real wallet to authorize a delegated **agent
//! key** (held by the front-end / sequencer). The agent key may PLACE and
//! SETTLE trades but may **NEVER withdraw collateral**. After authorization the
//! wallet can disconnect entirely; every subsequent order is signed by the
//! agent key and re-verified on-chain at settlement.
//!
//! On-chain this is the `AgentAuth` PDA, seeded `[b"agent", trader, agent]`.
//! This module holds the account, the permission bitmask, and the *pure*
//! validation logic (unit-tested below) so the instruction handlers stay thin.

use crate::errors::VegaError;
use anchor_lang::prelude::*;

/// Permission bit: the agent may place / settle trades on the trader's behalf.
pub const PERM_TRADE: u32 = 1 << 0;
/// Permission bit: withdraw collateral. **An agent must NEVER hold this bit.**
/// It exists only so the enforcement is explicit and testable: `authorize_agent`
/// rejects any request that sets it, and the withdraw/burn paths require the
/// real trader signer (an AgentAuth can never authorize a withdrawal).
pub const PERM_WITHDRAW: u32 = 1 << 1;

/// Validate the *requested* permissions for `authorize_agent`. The trade bit is
/// required; the withdraw bit is forbidden. Returns the sanitized permissions
/// (always exactly the bits the caller is allowed to hold).
pub fn sanitize_requested_permissions(requested: u32) -> Result<u32> {
    // Hard control: an agent can NEVER be granted withdraw authority.
    require!(
        requested & PERM_WITHDRAW == 0,
        VegaError::AgentWithdrawForbidden
    );
    // Must at least be able to trade (otherwise the auth is meaningless).
    require!(
        requested & PERM_TRADE != 0,
        VegaError::AgentPermissionMissing
    );
    // Strip any unknown/forbidden bits; an agent only ever holds PERM_TRADE.
    Ok(requested & PERM_TRADE)
}

/// Longest agent session `authorize_agent` grants: 30 days. A compiled
/// bound, so a leaked agent key stops working within it even if the owner
/// never revokes; a longer session needs a fresh authorisation.
pub const MAX_AGENT_SESSION_SECS: i64 = 30 * 24 * 60 * 60;

/// Pure checks of an `authorize_agent` request: the agent key is neither the
/// default key (no one can sign for it, so the authorisation would be dead
/// weight) nor the trader itself (the wallet signs its own orders without an
/// agent, and a self-agent would blur the line between the two); and the
/// session ends strictly after `now_ts` and no later than
/// `now_ts + MAX_AGENT_SESSION_SECS`. Expiry 0 (formerly "never") is refused
/// with every other past value.
pub fn validate_agent_session(
    trader: &Pubkey,
    agent: &Pubkey,
    expiry_ts: i64,
    now_ts: i64,
) -> Result<()> {
    require!(
        *agent != Pubkey::default() && agent != trader,
        VegaError::AgentKeyInvalid
    );
    let latest = now_ts
        .checked_add(MAX_AGENT_SESSION_SECS)
        .ok_or(VegaError::MathOverflow)?;
    require!(
        now_ts < expiry_ts && expiry_ts <= latest,
        VegaError::AgentExpiryInvalid
    );
    Ok(())
}

/// The cancel watermark an authorisation leaves on the agent's nonce account:
/// the higher of the current one and the requested `nonce_floor`, so it
/// never moves down and re-authorising never revives a cancelled order.
/// Refused once the watermark is `u64::MAX`: a revoked key is retired for
/// good, and a request that would itself retire the key is refused too.
pub fn authorised_watermark(current: u64, nonce_floor: u64) -> Result<u64> {
    require!(current != u64::MAX, VegaError::AgentRetired);
    let next = current.max(nonce_floor);
    require!(next != u64::MAX, VegaError::AgentRetired);
    Ok(next)
}

/// Pure validation that an AgentAuth may authorize a single order being
/// settled. Checks, in order:
///   1. authorization is active (not revoked),
///   2. the (trader, agent) binding matches the order,
///   3. the trade permission bit is present,
///   4. not expired: `now_ts < auth_expiry_ts`, always (an expiry of 0 is
///      never granted, and would read as expired).
///
/// Replay and cancellation are the caller's: the order nonce must clear the
/// agent's cancel watermark (`AgentNonce`), which `revoke_agent` sets to
/// `u64::MAX`.
pub fn validate_agent_for_trade(
    auth_active: bool,
    auth_trader: &Pubkey,
    auth_agent: &Pubkey,
    auth_permissions: u32,
    auth_expiry_ts: i64,
    order_trader: &Pubkey,
    order_agent: &Pubkey,
    now_ts: i64,
) -> Result<()> {
    require!(auth_active, VegaError::AgentRevoked);
    require!(auth_trader == order_trader, VegaError::AgentTraderMismatch);
    require!(auth_agent == order_agent, VegaError::AgentMismatch);
    require!(
        auth_permissions & PERM_TRADE != 0,
        VegaError::AgentPermissionMissing
    );
    require!(now_ts < auth_expiry_ts, VegaError::AgentExpired);
    Ok(())
}

#[cfg(test)]
mod tests;
