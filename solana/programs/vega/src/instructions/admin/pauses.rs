//! Domain2 authority pause control only. No activation, migration or economics.
//! Soft pause retains existing both-party reduction rules; hard pause blocks fills.
//! Deposits and funded withdrawals retain their two-flag gates; funding publication
//! stops only under the hard pause.
use crate::constants::VEGA_STATE_SEED;
use crate::{
    errors::VegaError,
    events::ProtocolPauseSet,
    state::{config::ProtocolPauseScope, VegaState},
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
pub struct SetFundingPauses<'info> {
    #[account(
        mut,
        seeds = [VEGA_STATE_SEED],
        bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    pub authority: Signer<'info>,
}

/// Callable even when either pause is set. The authority cannot change the raw
/// accounting tail, account allocation, authority roles or any monetary field.
/// Lifting the global pause records the time (`VegaState::global_unpaused_ts`).
pub fn set_funding_pauses(
    ctx: Context<SetFundingPauses>,
    paused: bool,
    global_pause: bool,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    crate::instructions::admin::clearing_funding_debt_domain_controls::g_roles(
        &ctx.accounts.to_account_infos(),
        Some(0),
    )?;
    require!(
        ctx.remaining_accounts.is_empty(),
        crate::instructions::admin::clearing_funding_state::FundingAdmissionError::Binding
    );
    require_keys_eq!(
        ctx.accounts.authority.key(),
        ctx.accounts.vega_state.authority,
        VegaError::Unauthorized
    );
    // Never use supported_root: its paused-state rejection would strand recovery.
    let state = &mut ctx.accounts.vega_state;
    let (old_paused, old_global) = (state.paused, state.global_pause);
    state.paused = paused;
    state.global_pause = global_pause;
    // Lifting the global pause restarts every collateral sale's discount
    // curve (`auction_math::curve_start`): no buyer could buy while it held.
    // Only this lift moves it; pausing, the soft pause and a repeated
    // "off" leave it.
    state.global_unpaused_ts = unpaused_ts(
        old_global,
        global_pause,
        state.global_unpaused_ts,
        Clock::get()?.unix_timestamp,
    );
    // Both flags are written absolutely, so both are reported, changed or not:
    // an indexer sees a queued transaction that lifted an emergency pause.
    let by = ctx.accounts.authority.key();
    let slot = Clock::get()?.slot;
    for (scope, old, new) in [
        (ProtocolPauseScope::Global, old_global, global_pause),
        (ProtocolPauseScope::Soft, old_paused, paused),
    ] {
        emit!(ProtocolPauseSet {
            scope,
            old,
            new,
            by,
            by_pause_key: false,
            slot,
        });
    }
    Ok(())
}

/// The root's `global_unpaused_ts` after the global pause goes from `old`
/// to `new` at `now`: `now` when it is lifted, else unchanged.
pub(crate) fn unpaused_ts(old: bool, new: bool, last: i64, now: i64) -> i64 {
    if old && !new {
        now
    } else {
        last
    }
}

#[cfg(test)]
mod tests;
