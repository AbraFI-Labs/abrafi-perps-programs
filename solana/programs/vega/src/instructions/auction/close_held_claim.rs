//! `close_held_claim`: once no record of an event's held claim holds units
//! any more (`records_left == 0`: each was sold out or returned), anyone
//! closes the claim together with every one of its records, each account's
//! rent to the payer it recorded (`held_sale` module docs). Whatever is
//! still owed then (units sold out short of the claim) is reported in
//! `HeldClaimClosed` and stays unpaid: the units were the claim, and the
//! insurance fund and the lenders bear the shortfall; nothing is claimed
//! from the trader's later deposits. No token moves.
//!
//! Remaining accounts: one pair per record of the claim
//! (`HeldClaim::records_created`, the records that held units at the
//! release; any order), each the record (writable) and that record's rent
//! payer (writable). Every record must be passed, so no record's rent is
//! left behind once the claim is gone. A record's address follows from its
//! mint (the event's `UnsellableCollateralRecovered` events name each), or
//! the records are found by `getProgramAccounts` on Vega's
//! `RecoveredCollateral` accounts filtered by trader and `event_seq`.
//!
//! Checks, in order: the account constraints (canonical root, pool, the
//! claim's rent payer the claim's own, `Binding`); funding domain; the pool
//! bound (`Binding`); Vega's global pause (`Paused`); the held claim
//! (`HeldClaimMismatch`); no record left holding units (`HeldRecordsLeft`);
//! the pairs: whole pairs, one per record of the claim
//! (`CollateralSetIncomplete`), no record repeating a named account or
//! another and no rent payer one of the records (`Dependencies`), each
//! record Vega's, of this pool, trader and event at its canonical address
//! (`CollateralBinding`), writable (`CollateralBinding`), one of the
//! claim's (held for it, `UnitsNotHeld`) and empty (`HeldRecordsLeft`), its
//! rent payer the record's own and writable (`Binding`).
use crate::constants::{CASH_POOL_SEED, VEGA_STATE_SEED};
use crate::{
    clearing_core::ClearingError,
    errors::{CollateralError, LiquidationRecoveryError, VegaError},
    events::HeldClaimClosed,
    instructions::auction::held_sale::{bind_held_claim, bind_record},
    state::{funding::CashPool, HeldClaim, RecoveredCollateral, VegaState, CLAIMANT_INSURANCE},
    utils::close::close_account,
};
use anchor_lang::prelude::*;

/// Accounts per closed record in the remaining accounts.
pub(crate) const CLOSE_RECORD_PAIR: usize = 2;

#[derive(Accounts)]
#[instruction(epoch: u64, event_seq: u64)]
pub struct CloseHeldClaim<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        seeds = [
            CASH_POOL_SEED,
            vega_state.key().as_ref(),
            vega_state.settlement_mint.as_ref(),
            &epoch.to_le_bytes(),
        ],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    /// CHECK: the trader account the claim is for; only its key is used
    /// (in the claim's and the records' addresses).
    pub trader_account: UncheckedAccount<'info>,
    /// The event's held claim, closed to its rent payer; its address is
    /// checked in the handler.
    #[account(
        mut,
        close = claim_rent_payer,
    )]
    pub held_claim: Box<Account<'info, HeldClaim>>,
    /// CHECK: the payer the claim recorded; gets its rent back.
    #[account(
        mut,
        address = held_claim.rent_payer @ ClearingError::Binding,
    )]
    pub claim_rent_payer: UncheckedAccount<'info>,
}

pub fn close_held_claim<'info>(
    ctx: Context<'_, '_, '_, 'info, CloseHeldClaim<'info>>,
    epoch: u64,
    event_seq: u64,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let remaining = ctx.remaining_accounts;
    let a = ctx.accounts;
    let root = a.vega_state.key();
    let pool = a.pool.key();
    let trader = a.trader_account.key();
    a.pool.require_binding(epoch, &root)?;
    require!(!a.vega_state.global_pause, VegaError::Paused);
    bind_held_claim(
        &a.held_claim.key(),
        &a.held_claim,
        &pool,
        &trader,
        event_seq,
    )?;
    require!(
        a.held_claim.records_left == 0,
        LiquidationRecoveryError::HeldRecordsLeft
    );
    let named: Vec<Pubkey> = a.to_account_infos().iter().map(|x| x.key()).collect();
    let records = check_records(
        remaining,
        &named,
        &pool,
        &trader,
        event_seq,
        a.held_claim.records_created,
    )?;
    for pair in remaining.chunks(CLOSE_RECORD_PAIR) {
        close_account(&pair[0], &pair[1])?;
    }
    let c = &a.held_claim;
    emit!(HeldClaimClosed {
        trader_account: trader,
        pool,
        event_seq,
        records,
        insurance_unpaid: c.insurance_owed,
        lender_unpaid: c.lender_owed,
        adl_unpaid: c.adl_owed,
        insurance_repaid: c.insurance_repaid,
        lenders_repaid: c.lenders_repaid,
        adl_repaid: c.adl_repaid,
        trader_paid: c.trader_paid,
    });
    Ok(())
}

/// Binds every (record, rent payer) pair (module docs) before anything is
/// closed: exactly `records_created` distinct records of the claim. Returns
/// how many records there are.
#[inline(never)]
pub(crate) fn check_records(
    remaining: &[AccountInfo],
    named: &[Pubkey],
    pool: &Pubkey,
    trader: &Pubkey,
    event_seq: u64,
    records_created: u8,
) -> Result<u8> {
    require!(
        remaining.len() == usize::from(records_created) * CLOSE_RECORD_PAIR,
        CollateralError::CollateralSetIncomplete
    );
    let mut seen: Vec<Pubkey> = Vec::with_capacity(remaining.len());
    for pair in remaining.chunks(CLOSE_RECORD_PAIR) {
        let [record_ai, payer] = pair else {
            return err!(CollateralError::CollateralSetIncomplete);
        };
        let k = record_ai.key();
        require!(
            !named.contains(&k) && !seen.contains(&k),
            ClearingError::Dependencies
        );
        seen.push(k);
        require!(
            *record_ai.owner == crate::ID && record_ai.is_writable,
            CollateralError::CollateralBinding
        );
        let record =
            RecoveredCollateral::try_deserialize(&mut record_ai.try_borrow_data()?.as_ref())
                .map_err(|_| error!(CollateralError::CollateralBinding))?;
        let mint = record.mint;
        bind_record(&k, &record, pool, trader, event_seq, &mint)?;
        require!(
            record.claimant == CLAIMANT_INSURANCE,
            LiquidationRecoveryError::UnitsNotHeld
        );
        require!(record.units == 0, LiquidationRecoveryError::HeldRecordsLeft);
        require!(
            payer.key() == record.rent_payer && payer.is_writable,
            ClearingError::Binding
        );
    }
    // A rent payer may repeat (one payer usually funds every record), but
    // is never one of the records closed.
    require!(
        remaining
            .chunks(CLOSE_RECORD_PAIR)
            .all(|p| !seen.contains(&p[1].key())),
        ClearingError::Dependencies
    );
    u8::try_from(seen.len()).map_err(|_| error!(VegaError::MathOverflow))
}
