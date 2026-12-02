//! `cover_liquidation_loss`: the cover of a loss realized inside a trader's
//! liquidation event, signed by the liquidation key.
//!
//! It runs the ordinary cover (`cover_pending_loss::run_cover`) with these
//! differences: the trader's own queued gain is always applied first (it
//! cancels the trader's claim against its own debt and moves no pool cash),
//! and the soft pause does not stop the reassessment, since it never stops a
//! liquidation stage. The ordinary cover is refused while the account is
//! locked, so inside an event this is the only cover.
//!
//! The cover's effect goes into the event's snapshot as a delta instead of
//! advancing `health_seq`: the applied gain raises equity; a draw raises
//! cash and debt by the same amount and leaves equity unchanged. When the
//! account is then at or above its target with the loss counted, the event's
//! demand leaves every market round: no further fill is due.
//!
//! The outcome is kept on the event for the stage machine and the sale: a
//! forced lot opens for a loss only after this cover ran, and sells for a
//! loss left by a pool cash shortage or a deferral only while the account is
//! below maintenance margin with the loss counted; a loss the line cannot
//! cover (`SaleRequired`) is sold for whatever the health.
//!
//! Health reads (the reassessment's test, the maintenance read of the
//! classification) take the positions and counted collateral from the
//! event's fresh snapshot, not from the market and collateral accounts, so
//! the cover's accounts are the ordinary cover's fixed ones plus the policy
//! and the event at any portfolio size. Draws use vega-liquidity's
//! liquidation reason, which its liquidation switch gates; the old book
//! liquidation flag is not a reason to defer here.
//!
//! Remaining accounts: exactly `demand_pairs` (`PerpMarket`, round) pairs
//! of the markets the event still counts demand on, in the event's order
//! (`DemandAccountsIncomplete` otherwise). The pairs are read only when the
//! cover brings the account to its target, and then must name every such
//! market; with none passed the demand stays until the stage step or the
//! finish removes it.
use crate::constants::LIQUIDATION_POLICY_SEED;
use crate::{
    clearing::BASE_SCALE,
    clearing_core::ClearingError,
    errors::{LiquidationError, VegaError},
    events::LiquidationLossCovered,
    instructions::debt::cover_outcome::CoverOutcome,
    instructions::debt::cover_pending_loss::{run_cover, CoverMode, CoverPendingLoss},
    instructions::debt::debt_margin::atoms_to_cash,
    instructions::liquidation::event_steps::{
        fresh_equity, fresh_equity_gross, load_event, remove_all_demand, store_event,
        unconverted_snapshot_rate, DEMAND_REMOVAL_ACCOUNTS,
    },
    math::liquidation::liquidation_target,
    state::{
        LiquidationPolicy, LiquidationStage, COVER_DEFERRED, COVER_POOL_SHORT,
        COVER_SALE_REQUIRED, COVER_SETTLED,
    },
};
use anchor_lang::prelude::*;
// The nested cover context's generated client modules and bumps.
use crate::{
    __client_accounts_cover_pending_loss, __cpi_client_accounts_cover_pending_loss,
    instructions::debt::cover_pending_loss::CoverPendingLossBumps,
};

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

#[derive(Accounts)]
pub struct CoverLiquidationLoss<'info> {
    /// The ordinary cover's accounts; its `settler` signer is the
    /// liquidation key here.
    pub cover: CoverPendingLoss<'info>,
    #[account(
        seeds = [LIQUIDATION_POLICY_SEED, cover.vega_state.key().as_ref(), cover.pool.key().as_ref()],
        bump = policy.bump,
    )]
    pub policy: Box<Account<'info, LiquidationPolicy>>,
    /// CHECK: the trader's open event, loaded and bound to the lock in the
    /// handler (`EventMismatch` otherwise).
    #[account(mut)]
    pub event: UncheckedAccount<'info>,
}

/// The event's record of a cover outcome.
pub(crate) fn outcome_code(outcome: &CoverOutcome) -> u8 {
    match outcome {
        CoverOutcome::Covered | CoverOutcome::Borrowed { .. } => COVER_SETTLED,
        CoverOutcome::PoolShort { .. } => COVER_POOL_SHORT,
        CoverOutcome::SaleRequired { .. } => COVER_SALE_REQUIRED,
        CoverOutcome::Deferred { .. } | CoverOutcome::PriceUnavailable => COVER_DEFERRED,
    }
}

/// The snapshot after a cover that moved cross cash by `cash_delta` (exact
/// units) and borrowed `borrowed` atoms, `drawn` of them from the existing
/// reservation and `reassessed` newly reserved and drawn: equity, debt (cash
/// units), principal and reservation.
pub(crate) fn snapshot_after_cover(
    equity: i128,
    debt: u128,
    principal: u64,
    reserved: u64,
    cash_delta: i128,
    drawn: u64,
    reassessed: u64,
) -> Result<(i128, u128, u64, u64)> {
    let borrowed = drawn.checked_add(reassessed).ok_or_else(overflow)?;
    let lent = atoms_to_cash(borrowed)?;
    let lent_exact = i128::try_from(lent)
        .map_err(|_| overflow())?
        .checked_mul(BASE_SCALE)
        .ok_or_else(overflow)?;
    Ok((
        equity
            .checked_add(cash_delta)
            .and_then(|e| e.checked_sub(lent_exact))
            .ok_or_else(overflow)?,
        debt.checked_add(lent).ok_or_else(overflow)?,
        principal.checked_add(borrowed).ok_or_else(overflow)?,
        // A drawn reservation becomes principal; a reassessment's new
        // reservation is drawn whole in the same cover. A draw above the
        // snapshot's reservation means the line moved since part 2 without
        // voiding the snapshot: refuse rather than clamp.
        reserved
            .checked_sub(drawn)
            .ok_or_else(|| error!(LiquidationError::SnapshotReservationMismatch))?,
    ))
}

/// The stages the event cover runs in. The core build has no Repay or Sale
/// stage, so only Reduce.
#[cfg(feature = "borrow-auction")]
fn cover_stage(stage: LiquidationStage) -> bool {
    matches!(
        stage,
        LiquidationStage::Reduce | LiquidationStage::Repay | LiquidationStage::Sale
    )
}

#[cfg(not(feature = "borrow-auction"))]
fn cover_stage(stage: LiquidationStage) -> bool {
    stage == LiquidationStage::Reduce
}

pub fn cover_liquidation_loss<'info>(
    ctx: Context<'_, '_, '_, 'info, CoverLiquidationLoss<'info>>,
    epoch: u64,
    demand_pairs: u8,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.cover.vega_state.to_account_info())?;
    #[cfg(feature = "borrow-auction")]
    let caller_bump = ctx.bumps.cover.liquidity_caller;
    // The core build signs no line CPI.
    #[cfg(not(feature = "borrow-auction"))]
    let caller_bump = 0;
    let remaining = ctx.remaining_accounts;
    let a = ctx.accounts;
    let pool = a.cover.pool.key();
    let trader = a.cover.trader_account.key();
    require!(a.policy.pool == pool, ClearingError::Binding);
    require!(
        a.cover.config.is_liquidation_signer(&a.cover.settler.key()),
        LiquidationError::NotLiquidationKey
    );
    require!(a.policy.enabled, LiquidationError::PolicyDisabled);
    let mut event = load_event(&a.event.to_account_info(), &trader, &pool, &a.cover.cash)?;
    require!(cover_stage(event.stage), LiquidationError::WrongStage);
    let now = Clock::get()?.unix_timestamp;
    // The snapshot must be usable before anything moves; the cover's own
    // effect is then written into it (so its gross equity, without the
    // accrued fee, is what it rebases).
    fresh_equity_gross(&event, &a.cover.config, &a.cover.pool, &a.policy, &a.cover.cash, now, unconverted_snapshot_rate(&event.snapshot))?;
    let pairs = DEMAND_REMOVAL_ACCOUNTS
        .checked_mul(usize::from(demand_pairs))
        .ok_or_else(overflow)?;
    // The remaining accounts are exactly the demand pairs: the cover reads
    // positions and collateral from the event's snapshot, so it takes no
    // market or collateral accounts and fits the lock limit at eight
    // markets and eight mints.
    require!(
        remaining.len() == pairs,
        LiquidationError::DemandAccountsIncomplete
    );
    let run = run_cover(
        &mut a.cover,
        &[],
        caller_bump,
        epoch,
        CoverMode::Liquidation,
        Some(&event.snapshot),
    )?;
    let d = &mut event.snapshot;
    let (equity, debt, principal, reserved) = snapshot_after_cover(
        d.equity,
        d.debt,
        d.principal,
        d.reserved,
        run.cash_delta,
        run.drawn,
        run.reassessed,
    )?;
    d.equity = equity;
    d.debt = debt;
    d.principal = principal;
    d.reserved = reserved;
    d.cash_at = d.cash_at.checked_add(run.cash_delta).ok_or_else(overflow)?;
    let borrowed = run.drawn.checked_add(run.reassessed).ok_or_else(overflow)?;
    let applied = u64::try_from(run.netted / atoms_to_cash(1)?).map_err(|_| overflow())?;
    event.totals.own_gain_applied = event
        .totals
        .own_gain_applied
        .checked_add(applied)
        .ok_or_else(overflow)?;
    event.totals.line_drawn = event
        .totals
        .line_drawn
        .checked_add(borrowed)
        .ok_or_else(overflow)?;
    event.cover_outcome = outcome_code(&run.outcome);
    event.last_cover_slot = Clock::get()?.slot;
    if run.netted > 0 || borrowed > 0 {
        event.last_progress_ts = now;
    }

    // At the target with the loss counted, no further fill is due.
    let equity = fresh_equity(&event, &a.cover.config, &a.cover.pool, &a.policy, &a.cover.cash, now, unconverted_snapshot_rate(&event.snapshot))?;
    let target = liquidation_target(
        event.snapshot.mm,
        event.snapshot.im,
        a.policy.target_health_bps,
    )?;
    let at_target = equity >= 0 && equity.unsigned_abs() >= target;
    // Without the pairs the demand stays until the stage step or the finish
    // removes it: the cover's own accounts may leave no room for them.
    let left = if at_target && demand_pairs > 0 {
        remove_all_demand(&mut event, remaining, now)?
    } else {
        0
    };
    store_event(&a.event.to_account_info(), &event)?;
    emit!(LiquidationLossCovered {
        trader_account: trader,
        event_seq: event.event_seq,
        own_gain_applied: applied,
        drawn: run.drawn,
        reassessed: run.reassessed,
        outcome: event.cover_outcome,
        equity,
        target,
        demand_left_markets: left,
    });
    Ok(())
}

#[cfg(test)]
mod tests;
