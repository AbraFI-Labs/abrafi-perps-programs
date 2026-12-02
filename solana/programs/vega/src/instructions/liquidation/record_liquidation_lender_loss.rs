//! `record_liquidation_lender_loss`: at the LenderLoss stage, once the sale
//! has run out of collateral with the loan still unpaid, writes what the
//! trader's line still owes off as the lenders' loss (vega-liquidity
//! `record_lender_loss`: principal, interest and reservation fee, and the
//! reservation released). Moves no tokens. The liquidation key signs.
//!
//! The event can then finish flat with nothing owed, so it never stalls at
//! this stage.
//!
//! Checks, in order: the account constraints; funding domain; pool, config,
//! policy and cash bound (`Binding`); the signer is the liquidation key
//! (`NotLiquidationKey`); global pause (`Paused`); policy enabled
//! (`PolicyDisabled`); the lender-loss pause bit clear (`StagePaused`); the
//! trader's open event (`EventMismatch`) at LenderLoss (`WrongStage`); no
//! position left open in a market the escape released
//! (`ReleasedPositionOpen`); the collateral list bound; the settlement rate
//! (`RateSourceInvalid`; `SettlementRateUnavailable` while Broken; Alarm
//! runs at the read); flat, no event lot open, no pending loss beyond
//! what recovered collateral backs (as the stage step into LenderLoss: a
//! backed loss waits for its own exit, `restore_recovered_collateral` or
//! `release_recovered_backing`, and the loan is written off meanwhile) and
//! no collateral units left at all (a mint recorded as unsellable must have
//! been moved to its recovery vault first) (`StageConditions`); the line
//! accounts canonical (`LiquidityBinding`) and writable (`Dependencies`);
//! something owed (`NothingToWriteOff`); with collateral counted for margin,
//! the event snapshot completed after the last purchase or recovery
//! (`SnapshotExpired`) and the debt above its haircut credit H
//! (`StageConditions`: a secured loan is never written off); no free value
//! (the trader's shares beyond those held for a sale, after a USD loss
//! beside them is absorbed at the rate, one USD atom per share atom as the
//! loan's repayment normalises and takes them) the trader could still repay with
//! (`RepayDue`: `repay_liquidation_loan` runs at this stage, so nothing the
//! trader can pay is written off). Then the CPI (vega-liquidity's refusals keep
//! their codes: it is not stopped by the debt pause, and is stopped by its
//! global pause and while its liquidation switch is off), the line re-read
//! (owing and holding nothing, `RepayMismatch` otherwise), the debt marker
//! cleared, the event's `lender_loss_recorded` and progress, and
//! `LiquidationLenderLossRecorded`.
//!
//! Once the event's recovered-collateral backing was released, its held
//! claim is the one remaining account (writable; `recovery_claims`; none
//! before) and the write-off raises its `lender_owed` and
//! `lender_loss_share`: the lenders' later claim on the held units, after
//! the insurance fund's, readable after the event is gone.
use crate::constants::{
    CASH_POOL_SEED, FUNDING_CASH_SEED, FUNDING_COLLATERAL_SEED, LIQUIDATION_POLICY_SEED,
    PROTOCOL_CONFIG_SEED, VEGA_STATE_SEED,
};
use crate::{
    clearing_core::ClearingError,
    errors::{LiquidationError, SettlementError, VegaError},
    events::{DebtMarkerCleared, LiquidationLenderLossRecorded},
    instructions::auction::{
        liquidation_sale::{collateral_units_left, h_current},
        LotCpi,
    },
    instructions::collateral::collateral_value::require_collateral_list,
    instructions::debt::debt_margin,
    instructions::liquidation::event_steps::{
        load_event, released_leg_open, snapshot_flat, store_event, unbacked_loss,
    },
    instructions::liquidation::rate_paths::{normalise_bucket, pending_loss_atoms},
    instructions::liquidation::health_snapshot::require_cash,
    instructions::liquidation::recovery_claims::{load_held_claim, store_held_claim},
    state::{
        config::{ProtocolConfig, PROTOCOL_CONFIG_VERSION},
        funding::{CashPool, FundingCash},
        FundingCollateral, LiquidationPolicy, LiquidationStage, TraderAccount, VegaState,
        PAUSE_LENDER_LOSS,
    },
};
use crate::instructions::settlement::rate_accounts::{
    SettlementRateAccounts, SettlementRateAccountsBumps, __client_accounts_settlement_rate_accounts,
    __cpi_client_accounts_settlement_rate_accounts,
};
use anchor_lang::prelude::*;
use vega_liquidity::constants::{INTERFACE_VERSION, VEGA_LIQUIDITY_CALLER_SEED};
use vega_liquidity::instructions::RecordLenderLossArgs;

#[derive(Accounts)]
#[instruction(epoch: u64)]
pub struct RecordLiquidationLenderLoss<'info> {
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
    #[account(
        seeds = [LIQUIDATION_POLICY_SEED, vega_state.key().as_ref(), pool.key().as_ref()],
        bump = policy.bump,
    )]
    pub policy: Box<Account<'info, LiquidationPolicy>>,
    pub trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    /// CHECK: the trader's open event, loaded and bound to the lock in the
    /// handler (`EventMismatch` otherwise).
    #[account(mut)]
    pub event: UncheckedAccount<'info>,
    /// The liquidation key.
    pub signer: Signer<'info>,
    /// The trader's collateral list: no units may be left, and its debt
    /// marker is cleared.
    #[account(
        mut,
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = funding_collateral.bump,
    )]
    pub funding_collateral: Box<Account<'info, FundingCollateral>>,
    /// CHECK: the vega-liquidity program of this build.
    #[account(
        address = vega_liquidity::ID @ SettlementError::LiquidityBinding,
        executable,
    )]
    pub liquidity_program: UncheckedAccount<'info>,
    /// CHECK: Vega's data-less PDA that signs the CPI.
    #[account(
        seeds = [VEGA_LIQUIDITY_CALLER_SEED],
        bump,
    )]
    pub liquidity_caller: UncheckedAccount<'info>,
    /// CHECK: vega-liquidity's config; checked by
    /// `debt_margin::load_line_accounts` (canonical, naming Vega's caller).
    pub liquidity_config: UncheckedAccount<'info>,
    /// CHECK: the debt pool of the USDaf mint; checked as the config.
    #[account(mut)]
    pub debt_pool: UncheckedAccount<'info>,
    /// CHECK: the trader's line record; checked as the config.
    #[account(mut)]
    pub borrow_record: UncheckedAccount<'info>,
    /// The settlement rate the trader's pending loss is read at and a USD
    /// loss beside shares is absorbed at (the free value that must be 0 is
    /// then measured as the loan's repayment takes it, one USD atom per
    /// share atom): Alarm
    /// runs at the (lower) read; a Broken reading refuses
    /// (`SettlementRateUnavailable`).
    pub rate: SettlementRateAccounts<'info>,
}

pub fn record_liquidation_lender_loss<'info>(
    ctx: Context<'_, '_, '_, 'info, RecordLiquidationLenderLoss<'info>>,
    epoch: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let caller_bump = ctx.bumps.liquidity_caller;
    let remaining = ctx.remaining_accounts;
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
    require!(a.policy.enabled, LiquidationError::PolicyDisabled);
    require!(
        a.policy.pause_bits & PAUSE_LENDER_LOSS == 0,
        LiquidationError::StagePaused
    );
    let mut event = load_event(&a.event.to_account_info(), &trader, &pool, &a.cash)?;
    require!(
        event.stage == LiquidationStage::LenderLoss,
        LiquidationError::WrongStage
    );
    // The trader's own open leg in a released market may still repay part
    // of the loan: the lenders write nothing off while it is open.
    require!(
        !released_leg_open(&event),
        crate::errors::LiquidationRecoveryError::ReleasedPositionOpen
    );
    require_collateral_list(&a.funding_collateral, pool, epoch, trader)?;
    // Alarm runs at the (lower) read; Broken waits.
    let rate = a.rate.read(&root)?.protective()?;
    require!(
        snapshot_flat(&event)
            && event.lots.is_empty()
            && unbacked_loss(pending_loss_atoms(&a.cash, rate)?, event.recovered_value) == 0
            && !collateral_units_left(&a.funding_collateral, &event),
        LiquidationError::StageConditions
    );
    // The haircut credit a secured loan is measured against: the snapshot's,
    // read after the collateral last left (a purchase or a recovery).
    let h = if event.snapshot.collateral_counts {
        require!(h_current(&event), LiquidationError::SnapshotExpired);
        Some(event.snapshot.collateral_h)
    } else {
        None
    };
    // Value beyond the shares held for a sale repays the loan before any of
    // it is the lenders' loss. The loan's repayment
    // (`repay_liquidation_loan`) normalises the bucket at the rate and then
    // takes one share atom per USD atom until the debt pool converts, so
    // what it can still take is measured the same way: the bucket as the
    // repayment would normalise it (a USD loss beside shares, the shape a
    // deposit leaves while the rate is Broken, absorbed at the rate), then
    // whole atoms of the shares, carry included, beyond the locked
    // proceeds. Measured on a copy: this step writes no cash. Below a rate
    // of one this also catches a share atom worth less than one USD atom at
    // the rate, which the repayment still takes; measuring at the rate
    // would write it off and leave the atom with the trader.
    let mut cash = Box::new(FundingCash::clone(&a.cash));
    let mut cash_pool = Box::new(CashPool::clone(&a.pool));
    normalise_bucket(&mut cash, &mut cash_pool, rate)?;
    let free = crate::math::liquidation_shares::fee_free(
        cash.shares,
        cash.usd_cash,
        cash.carry,
        a.funding_collateral.proceeds_locked_total()?,
        0,
        crate::math::share_ledger::DEBT_POOL_RATE,
    )?
    .usd_atoms;
    require!(
        a.debt_pool.is_writable && a.borrow_record.is_writable,
        ClearingError::Dependencies
    );
    let held_claim = load_held_claim(remaining, &event, &trader, &pool)?;
    let written = write_off(a, &trader, caller_bump, free, h)?;
    let now = Clock::get()?.unix_timestamp;
    a.funding_collateral.has_debt = false;
    emit!(DebtMarkerCleared {
        pool,
        trader_account: trader,
        record_closed: false,
    });
    event.totals.lender_loss_recorded = event
        .totals
        .lender_loss_recorded
        .checked_add(written.amount)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    // After a release the held units carry the loan written off, so a
    // later sale can pay it back without the event.
    if let Some((claim_ai, mut claim)) = held_claim {
        event.totals.lender_claim_released = event
            .totals
            .lender_claim_released
            .checked_add(written.amount)
            .ok_or_else(|| error!(VegaError::MathOverflow))?;
        claim.add_lender_loss(written.amount)?;
        store_held_claim(claim_ai, &claim)?;
    }
    event.last_progress_ts = now;
    store_event(&a.event.to_account_info(), &event)?;
    emit!(LiquidationLenderLossRecorded {
        trader_account: trader,
        event_seq: event.event_seq,
        written_off: written.amount,
        reservation_released: written.released,
    });
    Ok(())
}

/// What the write-off recorded, USDaf atoms.
struct Written {
    amount: u64,
    released: u64,
}

/// Reads the line (canonical accounts, `LiquidityBinding`; something owed,
/// `NothingToWriteOff`; above the haircut credit `h` (cash units) when
/// collateral counts, `StageConditions`; no `free_cash` atoms left to repay
/// it with, `RepayDue`), writes all of it off by CPI, and re-reads it: it owes and
/// holds nothing, and the pool recorded exactly what it owed
/// (`RepayMismatch` otherwise).
#[inline(never)]
fn write_off<'info>(
    a: &RecordLiquidationLenderLoss<'info>,
    trader: &Pubkey,
    caller_bump: u8,
    free_cash: u64,
    h: Option<u128>,
) -> Result<Written> {
    use anchor_lang::InstructionData;
    let settlement_mint = a.vega_state.settlement_mint;
    let caller = a.liquidity_caller.key();
    let now = Clock::get()?.unix_timestamp;
    let (owed, loss_before, released) = {
        let before = Box::new(debt_margin::load_line_accounts(
            &settlement_mint,
            trader,
            &caller,
            &a.liquidity_config,
            &a.debt_pool,
            &a.borrow_record,
        )?);
        let Some(record) = before.record.as_ref() else {
            return err!(LiquidationError::NothingToWriteOff);
        };
        (
            debt_margin::current_owed(&before.config, &before.pool, record, now)?,
            before.pool.total_lender_loss,
            record.reserved,
        )
    };
    require!(owed > 0, LiquidationError::NothingToWriteOff);
    if let Some(h) = h {
        require!(
            debt_margin::atoms_to_cash(owed)? > h,
            LiquidationError::StageConditions
        );
    }
    require!(free_cash == 0, LiquidationError::RepayDue);
    LotCpi {
        program: &a.liquidity_program,
        config: &a.liquidity_config,
        caller: &a.liquidity_caller,
        caller_bump,
    }
    .invoke_with(
        &[
            (a.debt_pool.to_account_info(), true, false),
            (a.trader_account.to_account_info(), false, false),
            (a.borrow_record.to_account_info(), true, false),
        ],
        vega_liquidity::instruction::RecordLenderLoss {
            args: RecordLenderLossArgs {
                interface_version: INTERFACE_VERSION,
                max_principal: u64::MAX,
                max_interest_fee: u64::MAX,
            },
        }
        .data(),
    )?;
    let after = Box::new(debt_margin::load_line_accounts(
        &settlement_mint,
        trader,
        &caller,
        &a.liquidity_config,
        &a.debt_pool,
        &a.borrow_record,
    )?);
    let record_after = after
        .record
        .as_ref()
        .ok_or_else(|| error!(SettlementError::RepayMismatch))?;
    let amount = after
        .pool
        .total_lender_loss
        .checked_sub(loss_before)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    require!(
        debt_margin::current_owed(&after.config, &after.pool, record_after, now)? == 0
            && record_after.reserved == 0
            && amount == owed,
        SettlementError::RepayMismatch
    );
    Ok(Written { amount, released })
}
