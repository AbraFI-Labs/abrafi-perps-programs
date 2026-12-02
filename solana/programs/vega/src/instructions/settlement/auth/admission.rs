//! Signed-order authentication, admission and registry staging shared by
//! the funding fill, copy and liquidation-fill paths.
use crate::constants::AGENT_NONCE_SEED;
use crate::{
    clearing_core::{self, ClearingError, ClearingPortfolio, OrderConsumption},
    instructions::settlement::auth::agent,
    instructions::settlement::auth::order::*,
    instructions::settlement::auth::settle_order::*,
    state::{PerpMarket, TraderAccount},
};
use anchor_lang::prelude::*;

// A u64 fill does not bound cumulative signed clearing quantity. Compare only
// reduce-only orders in the full magnitude domain; never narrow/reset stored
// positions or cash, and leave the legacy u64-position guard/ABI unchanged.
pub(crate) fn assert_reduce_only_quantity(
    reduce_only: bool,
    quantity: i128,
    order_side: u8,
    fill_size: u64,
) -> Result<()> {
    if !reduce_only {
        return Ok(());
    }
    let closes =
        (quantity > 0 && order_side == SIDE_SELL) || (quantity < 0 && order_side == SIDE_BUY);
    require!(
        closes && fill_size > 0 && u128::from(fill_size) <= quantity.unsigned_abs(),
        SignedOrderError::ReduceOnlyViolation
    );
    Ok(())
}

// Requires the trader account on this root and at the order's account index, an active,
// unexpired, trade-only agent bound to that trader, and the canonical read-only agent nonce
// account; the order nonce must clear the cancel watermark, which `authorize_agent` raises
// to the requested floor and `revoke_agent` sets to `u64::MAX` (a revoked key never fills
// again, even if the same key is authorised later: that is refused). Signatures are
// checked elsewhere.
pub(crate) fn authenticate(
    o: &SignedOrder,
    t: &TraderAccount,
    auth: &crate::state::root::AgentAuth,
    nonce: &AccountInfo,
    root: Pubkey,
    now: i64,
) -> Result<()> {
    require!(
        t.owner == o.trader && t.vega_state == root,
        ClearingError::Binding
    );
    // Callers build the order from this account, so the signature already
    // binds the index; checked here too so a path that builds the order any
    // other way still cannot settle it on another of the owner's accounts.
    require!(
        t.account_index == o.account_index,
        SignedOrderError::AccountIndexMismatch
    );
    // A follower sub-account trades only through its copy mandate; its owner
    // may still close manually, but only with reduce-only orders. The binding
    // stays after a revoke until release, so a revoked follower is held here too.
    require!(
        t.copy_mandate == Pubkey::default() || o.reduce_only,
        SignedOrderError::FollowerOrderNotReduceOnly
    );
    require!(
        auth.permissions == agent::PERM_TRADE,
        ClearingError::Unsupported
    );
    agent::validate_agent_for_trade(
        auth.active,
        &auth.trader,
        &auth.agent,
        auth.permissions,
        auth.expiry_ts,
        &o.trader,
        &o.agent,
        now,
    )?;
    let (key, bump) = Pubkey::find_program_address(
        &[AGENT_NONCE_SEED, o.trader.as_ref(), o.agent.as_ref()],
        &crate::ID,
    );
    require!(
        nonce.key() == key && *nonce.owner == crate::ID && !nonce.executable && !nonce.is_writable,
        ClearingError::Binding
    );
    let state = AgentNonce::try_deserialize(&mut nonce.try_borrow_data()?.as_ref())?;
    require!(
        state.initialized()
            && state.trader == o.trader
            && state.agent == o.agent
            && state.bump == bump,
        ClearingError::Binding
    );
    require!(
        o.nonce > state.cancel_watermark,
        SignedOrderError::NonceBelowWatermark
    );
    Ok(())
}

pub(crate) fn admit_semantics(o: &SignedOrder, market: &PerpMarket) -> Result<u16> {
    // Each counterparty selects its own compartment independently.
    require!(o.margin_mode <= MARGIN_ISOLATED, ClearingError::Unsupported);
    require!(
        !is_trigger_type(o.otype)
            || matches!(o.trigger_source, TRIGGER_SOURCE_MARK | TRIGGER_SOURCE_INDEX),
        ClearingError::Unsupported
    );
    let effective =
        effective_initial_margin_bps(o, market.max_leverage, market.initial_margin_bps)?;
    Ok(effective)
}

/// One signed party's admission, shared by every settler-submitted fill
/// (the ordinary fill's makers and taker, a liquidation fill's maker):
/// authentication (trader binding, follower, agent, nonce watermark), then
/// the order's semantics, then its post-only role, in this order. Returns
/// the order's effective IM rate.
#[allow(clippy::too_many_arguments)]
pub(crate) fn admit_signed_party(
    o: &SignedOrder,
    t: &TraderAccount,
    auth: &crate::state::root::AgentAuth,
    nonce: &AccountInfo,
    root: Pubkey,
    market: &PerpMarket,
    role: FillRole,
    now: i64,
) -> Result<u16> {
    authenticate(o, t, auth, nonce, root, now)?;
    let im_bps = admit_semantics(o, market)?;
    assert_post_only_role(o.post_only, role)?;
    Ok(im_bps)
}

/// Records an order staged by `stage_order_at_prior` in its portfolio: its
/// lifecycle history, then its consumption in the order registry.
pub(crate) fn record_staged(
    p: &mut ClearingPortfolio,
    o: &SignedOrder,
    market: Pubkey,
    digest: [u8; 32],
    staged: (usize, OrderConsumption),
    now: i64,
) -> Result<()> {
    let (i, consumed) = staged;
    crate::clearing_lifecycle::record(p, o, market, digest, consumed.filled_size, now)?;
    p.orders[i] = consumed;
    let count = u8::try_from(i + 1).map_err(|_| error!(SignedOrderError::ArithmeticOverflow))?;
    p.order_count = p.order_count.max(count);
    Ok(())
}


/// `stage_order` for a settler-submitted fill that names the order's filled
/// size it was built against. A signed order carries no fill identity, so
/// without this a resent or rebuilt partial fill would settle again up to the
/// signed size. The stored size must equal `expected_prior` (an order not yet
/// recorded has 0), else `SignedOrderError::FillReplay`; the existing identity and
/// cancel-watermark refusals (`ClearingError::Replay`) come first.
pub(crate) fn stage_order_at_prior(
    p: &ClearingPortfolio,
    o: &SignedOrder,
    size: u64,
    digest: [u8; 32],
    expected_prior: u64,
) -> Result<(usize, OrderConsumption)> {
    clearing_core::stage_order_progress(p, o.agent, o.nonce, o.size, o.expiry, digest, |prior| {
        require!(prior == expected_prior, SignedOrderError::FillReplay);
        tif_progress(o.tif, o.size, prior, size).map(|(filled, _)| filled)
    })
}

/// Stages `o` filling `size` against the portfolio's order registry (the
/// staging the registry tests drive directly).
#[cfg(test)]
pub(crate) fn stage_order(
    p: &ClearingPortfolio,
    o: &SignedOrder,
    size: u64,
    digest: [u8; 32],
) -> Result<(usize, OrderConsumption)> {
    clearing_core::stage_order_progress(p, o.agent, o.nonce, o.size, o.expiry, digest, |prior| {
        // Retain the actual filled size, not the remainder.
        tif_progress(o.tif, o.size, prior, size).map(|(filled, _)| filled)
    })
}

#[cfg(test)]
mod tests;
