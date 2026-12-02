//! `release_recovered_backing`: collateral recovered for a liquidation event
//! that stays unsellable stops backing the event, and the insurance fund
//! becomes the first claimant of the held units. The liquidation key signs.
//! No token moves.
//!
//! Every record still backing the event (units, no claimant) needs an exit
//! before the event can end (`RecoveredUnitsBacking`). If the mint sells
//! again the units are restored (`restore_recovered_collateral`), unless
//! the insurance fund or loss ADL has paid on the event, not been paid back,
//! and no loss is pending. If it does not, or they hold the units that way,
//! the account would stay locked for good; so once the
//! event has made no progress for the policy's `escape_after_secs` (the
//! same hold as the escape) and every recovered mint still backing it is
//! unsellable now (any mint, while the units are held for the fund and
//! ADL), this releases
//! them: `recovered_value` and `backing_records` fall to 0
//! and each record holding units names the insurance fund its first
//! claimant (`claimant`). The event's `HeldClaim` is created (its rent paid
//! by `payer`) and records what is owed out of the held units, all records
//! together:
//! - the insurance fund: every payment it made on the event, less what a
//!   liquidation lot of restored units already paid back
//!   (`insurance_owed`), whether toward a loss the units backed or not;
//! - the lenders: the loan written off for the event and not recovered
//!   (`lender_owed`, `lender_loss_share`);
//! - the insurance fund again, after the lenders: every loss-ADL cover of
//!   the event, less what such a lot already paid for it (`adl_owed`);
//!
//! and every later payment, cover or write-off of the event adds to it.
//! With a loss still backed (`min(pending loss, recovered_value)` > 0), that
//! loss is released (`backing_released`) and the event moves to Insurance;
//! with none (the trader paid it, or the units were unvalued), the event
//! keeps its stage.
//!
//! The ordinary steps then run unchanged: the fund pays within the event's
//! budget, loss ADL takes the rest (`loss_adl`), and the residual waits for
//! the escape. The units stay in the recovery vault: the insurance fund
//! never holds collateral tokens. Once the event closed, a held sale of
//! any of them (`open_held_sale`, `buy_held_collateral`) pays the held
//! claim down in the order of `held_sale_waterfall`, and the trader is paid
//! only once it is used up; what is not needed goes back to the trader as
//! units (`return_held_collateral`). No
//! second release can follow: nothing more is recovered for a released
//! event (`RecoveryReleased`), and the held claim's address is taken.
//!
//! Remaining accounts: one group per mint of the event's `recovered_mints`,
//! in its order: the event's record of the mint (writable), the mint's
//! registry entry, the entry's price account and the mint's auction market
//! at its canonical vega-liquidity address (an empty address is no market).
//!
//! Checks, in order: the account constraints (canonical root, config,
//! pool, policy, trader, cash, collateral list); funding domain; pool,
//! config, policy, trader and cash bound (`Binding`); the liquidation key
//! (`NotLiquidationKey`); the global pause (`Paused`); the trader's open
//! event (`EventMismatch`) with the sequence passed (`EventMismatch`) at
//! Sale or a later stage (`WrongStage`); from Sale, no event lot open
//! (`LotsStillOpen`) and no collateral units left to sell
//! (`StageConditions`), as Sale → Insurance; a record still backing the
//! event (`NoBackedLoss`); no release yet and no held claim at its address
//! (`RecoveryReleased`); the settlement rate (`RateSourceInvalid`;
//! `SettlementRateUnavailable` while Broken; Alarm runs at the read); one
//! group per recovered mint (`CollateralSetIncomplete`),
//! none repeated (`Dependencies`), each record this trader's, event's and
//! mint's at its canonical address and writable (`CollateralBinding`),
//! each entry this root's and mint's at its address (`CollateralBinding`),
//! its price account (`OracleBinding`) and market (`LiquidityBinding`);
//! every mint whose record still backs the loss unsellable now, for a
//! reason of `mark_collateral_unsellable` or the unsold-lot streak
//! (`MintSellableAgain`: restore it instead), unless the units are held for
//! the insurance fund and loss ADL (they paid, not paid back, and no loss is
//! pending: then no restore is possible, `ClaimedUnitsHeld`, and a sellable
//! mint is released as well); the hold
//! over (`BackingHoldActive`; an escape delay of 0 never releases). The held
//! claim is created at `[HELD_CLAIM_SEED, pool, trader_account, event_seq]`;
//! one that exists already is refused (`RecoveryReleased`).
use crate::constants::{
    CASH_POOL_SEED, FUNDING_CASH_SEED, FUNDING_COLLATERAL_SEED, HELD_CLAIM_SEED,
    LIQUIDATION_POLICY_SEED, PROTOCOL_CONFIG_SEED, VEGA_STATE_SEED,
};
use crate::{
    clearing_core::ClearingError,
    errors::{CollateralError, LiquidationError, LiquidationRecoveryError, VegaError},
    events::RecoveredBackingReleased,
    instructions::auction::liquidation_sale::collateral_units_left,
    instructions::auction::mark_collateral_unsellable::unsellable_reason,
    instructions::collateral::collateral_value::require_collateral_list,
    instructions::liquidation::event_steps::{load_event, store_event},
    instructions::liquidation::rate_paths::pending_loss_atoms,
    instructions::liquidation::health_snapshot::require_cash,
    state::{
        config::{ProtocolConfig, PROTOCOL_CONFIG_VERSION},
        funding::{CashPool, FundingCash},
        CollateralAsset, FundingCollateral, HeldClaim, LiquidationEvent, LiquidationPolicy,
        LiquidationStage, RecoveredCollateral, TraderAccount, VegaState, CLAIMANT_INSURANCE,
        COLLATERAL_ASSET_SEED, HELD_CLAIM_VERSION, RECOVERED_COLLATERAL_SEED,
        RECOVERED_COLLATERAL_VERSION, RECOVERY_RELEASED_BACKED, RECOVERY_RELEASED_UNBACKED,
    },
};
use crate::instructions::settlement::rate_accounts::{
    SettlementRateAccounts, SettlementRateAccountsBumps, __client_accounts_settlement_rate_accounts,
    __cpi_client_accounts_settlement_rate_accounts,
};
use anchor_lang::prelude::*;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

/// Accounts per recovered mint in the remaining accounts.
pub(crate) const RELEASE_GROUP: usize = 4;

#[derive(Accounts)]
#[instruction(epoch: u64, event_seq: u64)]
pub struct ReleaseRecoveredBacking<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    #[account(
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    /// The escape delay is the hold.
    #[account(
        seeds = [LIQUIDATION_POLICY_SEED, vega_state.key().as_ref(), pool.key().as_ref()],
        bump = policy.bump,
    )]
    pub policy: Box<Account<'info, LiquidationPolicy>>,
    pub trader_account: Box<Account<'info, TraderAccount>>,
    /// The pending loss.
    #[account(
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    /// From Sale: no collateral may be left to sell.
    #[account(
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = funding_collateral.bump,
    )]
    pub funding_collateral: Box<Account<'info, FundingCollateral>>,
    /// CHECK: the trader's open event, loaded and bound to the lock in the
    /// handler (`EventMismatch` otherwise).
    #[account(mut)]
    pub event: UncheckedAccount<'info>,
    /// The event's held claim, created here. One release per event: an
    /// existing claim is refused in the handler (`RecoveryReleased`), after
    /// the checks a second release fails first (`NoBackedLoss`).
    #[account(
        init_if_needed,
        payer = payer,
        space = HeldClaim::LEN,
        seeds = [
            HELD_CLAIM_SEED,
            pool.key().as_ref(),
            trader_account.key().as_ref(),
            &event_seq.to_le_bytes(),
        ],
        bump,
    )]
    pub held_claim: Box<Account<'info, HeldClaim>>,
    /// The liquidation key.
    pub signer: Signer<'info>,
    /// Pays the held claim's rent; recorded as its `rent_payer`, which gets
    /// it back when `close_held_claim` closes the claim.
    #[account(mut)]
    pub payer: Signer<'info>,
    pub system_program: Program<'info, System>,
    /// The settlement rate the trader's pending loss is read at (what the
    /// held units back): Alarm runs at the (lower) read; a Broken reading
    /// refuses (`SettlementRateUnavailable`).
    pub rate: SettlementRateAccounts<'info>,
}

pub fn release_recovered_backing<'info>(
    ctx: Context<'_, '_, '_, 'info, ReleaseRecoveredBacking<'info>>,
    epoch: u64,
    event_seq: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let remaining = ctx.remaining_accounts;
    let claim_bump = ctx.bumps.held_claim;
    let a = ctx.accounts;
    let root = a.vega_state.key();
    let pool = a.pool.key();
    let trader = a.trader_account.key();
    a.pool.require_binding(epoch, &root)?;
    require!(
        a.config.version == PROTOCOL_CONFIG_VERSION
            && a.policy.pool == pool
            && a.trader_account.vega_state == root,
        ClearingError::Binding
    );
    require_cash(&a.cash, &pool, epoch, &trader)?;
    require!(
        a.config.is_liquidation_signer(&a.signer.key()),
        LiquidationError::NotLiquidationKey
    );
    require!(!a.vega_state.global_pause, VegaError::Paused);
    let event_ai = a.event.to_account_info();
    let mut event = load_event(&event_ai, &trader, &pool, &a.cash)?;
    require!(
        event.event_seq == event_seq,
        LiquidationError::EventMismatch
    );
    require!(
        crate::instructions::auction::restore_recovered_collateral::restorable_stage(event.stage),
        LiquidationError::WrongStage
    );
    require_collateral_list(&a.funding_collateral, pool, epoch, trader)?;
    if event.stage == LiquidationStage::Sale {
        require!(event.lots.is_empty(), LiquidationError::LotsStillOpen);
        require!(
            !collateral_units_left(&a.funding_collateral, &event),
            LiquidationError::StageConditions
        );
    }
    require!(
        event.backing_records > 0,
        LiquidationRecoveryError::NoBackedLoss
    );
    require!(
        !event.released() && a.held_claim.version == 0,
        LiquidationRecoveryError::RecoveryReleased
    );
    // The loss at the instruction's rate (Alarm at the read, Broken waits).
    let rate = a.rate.read(&a.vega_state.key())?.protective()?;
    let pending = pending_loss_atoms(&a.cash, rate)?;
    let backed = pending.min(event.recovered_value);
    let now = Clock::get()?.unix_timestamp;
    let mut records = load_records(a, &event, remaining, &trader, &pool, now, pending)?;
    let held = now
        .checked_sub(event.last_progress_ts)
        .ok_or_else(overflow)?;
    require!(
        hold_over(event.last_progress_ts, a.policy.escape_after_secs, now),
        LiquidationRecoveryError::BackingHoldActive
    );

    let dropped = event.recovered_value;
    let from_stage = event.stage;
    let released_records =
        u8::try_from(records.iter().filter(|r| r.backing()).count()).map_err(|_| overflow())?;
    let records_left =
        u8::try_from(records.iter().filter(|r| r.units > 0).count()).map_err(|_| overflow())?;
    for r in records.iter_mut().filter(|r| r.units > 0) {
        r.claimant = CLAIMANT_INSURANCE;
    }
    release_on_event(&mut event, backed, now)?;
    let claim = held_claim_at_release(
        &event,
        trader,
        pool,
        records_left,
        claim_bump,
        a.payer.key(),
        now,
    );
    a.held_claim.set_inner(claim);
    for (group, r) in remaining.chunks(RELEASE_GROUP).zip(&records) {
        let mut out = group[0].try_borrow_mut_data()?;
        let mut w: &mut [u8] = &mut out[..];
        r.try_serialize(&mut w)?;
    }
    store_event(&event_ai, &event)?;
    let c = &a.held_claim;
    emit!(RecoveredBackingReleased {
        trader_account: trader,
        event_seq,
        released: backed,
        recovered_value_dropped: dropped,
        records: released_records,
        from_stage: from_stage as u8,
        held_secs: held,
        kind: event.recovery_released,
        held_claim: c.key(),
        insurance_owed: c.insurance_owed,
        lender_owed: c.lender_owed,
        adl_owed: c.adl_owed,
    });
    Ok(())
}

/// The event's held claim as the release creates it: everything the
/// insurance fund paid and loss ADL covered on the event so far less what
/// the event's lots paid back (`release_on_event`), and the loan written
/// off and not recovered.
pub(crate) fn held_claim_at_release(
    event: &LiquidationEvent,
    trader: Pubkey,
    pool: Pubkey,
    records_left: u8,
    bump: u8,
    rent_payer: Pubkey,
    now: i64,
) -> HeldClaim {
    HeldClaim {
        version: HELD_CLAIM_VERSION,
        bump,
        trader_account: trader,
        pool,
        event_seq: event.event_seq,
        kind: event.recovery_released,
        released_ts: now,
        records_left,
        records_created: records_left,
        insurance_owed: event.totals.released_insured,
        lender_owed: event.totals.lender_claim_released,
        lender_loss_share: event.totals.lender_claim_released,
        adl_owed: event.totals.released_adl,
        rent_payer,
        ..HeldClaim::default()
    }
}

/// Whether the hold before a release is over: the escape delay is set and
/// the event made no progress for all of it.
pub(crate) fn hold_over(last_progress_ts: i64, escape_after_secs: u32, now: i64) -> bool {
    escape_after_secs > 0
        && now
            .checked_sub(last_progress_ts)
            .is_some_and(|held| held >= i64::from(escape_after_secs))
}

/// The event's side of a release: nothing recovered backs the loss any
/// more and no record backs the event; the claim totals start from
/// everything the insurance fund paid, loss ADL covered and the debt pool
/// wrote off on the event and no sale has paid back yet, so nothing a
/// restored lot repaid is claimed again. With a backed loss
/// (`released` > 0) it is recorded and the event moves to Insurance; with
/// none, the event keeps its stage. Progress is now either way.
pub(crate) fn release_on_event(
    event: &mut LiquidationEvent,
    released: u64,
    now: i64,
) -> Result<()> {
    event.recovered_value = 0;
    event.backing_records = 0;
    event.totals.released_insured = event.totals.insurance_unrepaid();
    event.totals.released_adl = event.totals.adl_unrepaid();
    event.totals.lender_claim_released = event.totals.lender_loss_unrecovered();
    if released > 0 {
        event.recovery_released = RECOVERY_RELEASED_BACKED;
        event.totals.backing_released = event
            .totals
            .backing_released
            .checked_add(released)
            .ok_or_else(overflow)?;
        event.stage = LiquidationStage::Insurance;
    } else {
        event.recovery_released = RECOVERY_RELEASED_UNBACKED;
    }
    event.last_progress_ts = now;
    Ok(())
}

/// Loads and binds one record per recovered mint (module docs), and
/// requires every mint whose record still backs the loss to be unsellable
/// now (`MintSellableAgain`).
#[inline(never)]
fn load_records<'info>(
    a: &ReleaseRecoveredBacking<'info>,
    event: &LiquidationEvent,
    remaining: &[AccountInfo<'info>],
    trader: &Pubkey,
    pool: &Pubkey,
    now: i64,
    pending: u64,
) -> Result<Vec<RecoveredCollateral>> {
    let mints = &event.recovered_mints;
    let expected = mints
        .len()
        .checked_mul(RELEASE_GROUP)
        .ok_or_else(overflow)?;
    require!(
        remaining.len() == expected,
        CollateralError::CollateralSetIncomplete
    );
    let named: Vec<Pubkey> = a.to_account_infos().iter().map(|x| x.key()).collect();
    for (i, ai) in remaining.iter().enumerate() {
        let k = ai.key();
        // Price feeds may be shared by several mints.
        let feed = i % RELEASE_GROUP == 2;
        require!(
            !named.contains(&k)
                && !remaining[..i]
                    .iter()
                    .enumerate()
                    .any(|(j, x)| x.key() == k && !(feed && j % RELEASE_GROUP == 2)),
            ClearingError::Dependencies
        );
    }
    let root = a.vega_state.key();
    let event_seq = event.event_seq;
    let claimed = event
        .totals
        .units_held_for_claims(pending);
    let mut out = Vec::with_capacity(mints.len());
    for (mint, group) in mints.iter().zip(remaining.chunks(RELEASE_GROUP)) {
        let [record_ai, asset_ai, oracle, market] = group else {
            return err!(CollateralError::CollateralSetIncomplete);
        };
        require!(
            *record_ai.owner == crate::ID && record_ai.is_writable,
            CollateralError::CollateralBinding
        );
        let record =
            RecoveredCollateral::try_deserialize(&mut record_ai.try_borrow_data()?.as_ref())
                .map_err(|_| error!(CollateralError::CollateralBinding))?;
        let key = Pubkey::create_program_address(
            &[
                RECOVERED_COLLATERAL_SEED,
                pool.as_ref(),
                trader.as_ref(),
                &event_seq.to_le_bytes(),
                mint.as_ref(),
                &[record.bump],
            ],
            &crate::ID,
        )
        .map_err(|_| error!(CollateralError::CollateralBinding))?;
        require!(
            record_ai.key() == key
                && record.version == RECOVERED_COLLATERAL_VERSION
                && record.trader_account == *trader
                && record.pool == *pool
                && record.event_seq == event_seq
                && record.mint == *mint,
            CollateralError::CollateralBinding
        );
        require!(
            *asset_ai.owner == crate::ID,
            CollateralError::CollateralBinding
        );
        let asset = Box::new(
            CollateralAsset::try_deserialize(&mut asset_ai.try_borrow_data()?.as_ref())
                .map_err(|_| error!(CollateralError::CollateralBinding))?,
        );
        let asset_key = Pubkey::create_program_address(
            &[
                COLLATERAL_ASSET_SEED,
                root.as_ref(),
                mint.as_ref(),
                &[asset.bump],
            ],
            &crate::ID,
        )
        .map_err(|_| error!(CollateralError::CollateralBinding))?;
        require!(
            asset_ai.key() == asset_key && asset.vega_state == root && asset.mint == *mint,
            CollateralError::CollateralBinding
        );
        let unsold = event.unsold_mint == *mint
            && event.unsold_lots >= a.policy.unsold_lots_before_unsellable;
        let reason =
            unsellable_reason(&asset, oracle, market, mint, a.policy.feed_silent_secs, now)?;
        // Once the fund or loss ADL has paid and no loss is pending, no
        // restore can return the units (`ClaimedUnitsHeld`), so a sellable
        // mint is released too. With a loss pending a sellable mint is
        // restored instead: its lot pays the loss and then the fund.
        require!(
            !record.backing() || unsold || reason.is_some() || claimed,
            LiquidationError::MintSellableAgain
        );
        out.push(record);
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
