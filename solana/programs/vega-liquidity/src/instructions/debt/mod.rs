pub mod accrue_interest;
pub mod draw_line;
pub mod fund_debt_pool;
pub mod init_debt_pool;
pub mod receive_auction_fee;
pub mod record_lender_loss;
pub mod recover_lender_loss;
pub mod release_line;
pub mod repay;
pub mod reserve_line;
pub mod set_debt_params;
pub mod set_line_authorization;
pub mod set_line_params;
pub mod withdraw_debt_pool;

pub use accrue_interest::*;
pub use draw_line::*;
pub use fund_debt_pool::*;
pub use init_debt_pool::*;
pub use receive_auction_fee::*;
pub use record_lender_loss::*;
pub use recover_lender_loss::*;
pub use release_line::*;
pub use repay::*;
pub use reserve_line::*;
pub use set_debt_params::*;
pub use set_line_authorization::*;
pub use set_line_params::*;
pub use withdraw_debt_pool::*;

use anchor_lang::prelude::*;

use anchor_lang::system_program;

use crate::constants::{ACCOUNT_VERSION, BORROW_RECORD_SEED};
use crate::errors::LiquidityError;
use crate::events::{InterestAccrued, ReservationFeeAccrued};
use crate::math::{Accrual, FeeAccrual};
use crate::state::{BorrowRecord, DebtPool, LiquidityConfig};

/// Emits `InterestAccrued` for an accrual that covered any time. Every debt
/// path accrues before it changes cash or debt, so the event stream shows
/// each interval's rate.
pub(crate) fn emit_accrual(pool: Pubkey, a: &Accrual, now: i64) {
    if a.dt > 0 {
        emit!(InterestAccrued {
            pool,
            accumulator_before: a.accumulator_before,
            accumulator_after: a.accumulator_after,
            rate_bps: a.rate_bps,
            utilisation_bps: a.utilisation_bps,
            dt: a.dt,
            ts: now,
        });
    }
}

/// Emits `ReservationFeeAccrued` when the fee accumulator moved (never while
/// the fee is 0 or the debt pool is paused).
pub(crate) fn emit_fee_accrual(pool: Pubkey, f: &FeeAccrual, now: i64) {
    if f.accumulator_after != f.accumulator_before {
        emit!(ReservationFeeAccrued {
            pool,
            accumulator_before: f.accumulator_before,
            accumulator_after: f.accumulator_after,
            rate_bps: f.rate_bps,
            dt: f.dt,
            ts: now,
        });
    }
}

/// Emits the events of both accruals.
pub(crate) fn emit_line_accrual(pool: Pubkey, a: &Accrual, f: &FeeAccrual, now: i64) {
    emit_accrual(pool, a, now);
    emit_fee_accrual(pool, f, now);
}

/// Accrues the debt pool at `pool_info` (the canonical address, checked by
/// the caller's seeds) at the rate parameters, reservation fee and pause
/// state `config` holds now (interest and fee), before the caller changes
/// any of them, so time already passed is charged at the old state. `None`
/// while the pool is not created (an empty system account); data under
/// another owner is refused.
pub(crate) fn accrue_created_pool(
    pool_info: &AccountInfo,
    config: &LiquidityConfig,
    config_key: Pubkey,
    now: i64,
) -> Result<Option<(Accrual, FeeAccrual)>> {
    if pool_info.owner != &crate::ID {
        // Lamports sent to the address do not matter; data under another
        // owner cannot exist at this PDA, but is refused rather than ignored.
        require!(
            pool_info.owner == &system_program::ID && pool_info.data_is_empty(),
            LiquidityError::InvalidDebtPool
        );
        return Ok(None);
    }
    // Owner checked above; `try_deserialize` checks the discriminator.
    let mut pool = DebtPool::try_deserialize(&mut &pool_info.try_borrow_data()?[..])?;
    require_keys_eq!(pool.config, config_key, LiquidityError::InvalidDebtPool);
    let accruals = pool.accrue_line(now, config)?;
    // Same fixed-size layout, so it fits the existing allocation exactly.
    pool.try_serialize(&mut &mut pool_info.try_borrow_mut_data()?[..])?;
    Ok(Some(accruals))
}

/// Reads the line record of (`pool`, `trader_account`) from `info`, which the
/// reserve, release and draw instructions take unchecked so that a missing
/// record is refused by name (`LineRecordMissing`) rather than by Anchor's
/// generic "not initialized". Checks, in order: owned by this program with
/// data (else `LineRecordMissing`); the `BorrowRecord` discriminator; the
/// address is the canonical record PDA of this pool and trader, derived with
/// the bump the record stored when this program created it (else
/// `RecordMismatch`); the account version (else `RecordMismatch`). The
/// fields' own pool and trader are checked by the preflight quote.
pub(crate) fn load_line_record(
    info: &AccountInfo,
    pool: &Pubkey,
    trader_account: &Pubkey,
) -> Result<BorrowRecord> {
    require!(
        info.owner == &crate::ID && !info.data_is_empty(),
        LiquidityError::LineRecordMissing
    );
    let record = BorrowRecord::try_deserialize(&mut &info.try_borrow_data()?[..])?;
    let expected = Pubkey::create_program_address(
        &[
            BORROW_RECORD_SEED,
            pool.as_ref(),
            trader_account.as_ref(),
            &[record.bump],
        ],
        &crate::ID,
    )
    .map_err(|_| error!(LiquidityError::RecordMismatch))?;
    require_keys_eq!(info.key(), expected, LiquidityError::RecordMismatch);
    require!(
        record.version == ACCOUNT_VERSION,
        LiquidityError::RecordMismatch
    );
    Ok(record)
}

/// Writes a record read by `load_line_record` back to its account (marked
/// `mut` in the caller's context). The layout is fixed-size, so it fits the
/// existing allocation exactly.
pub(crate) fn store_line_record(info: &AccountInfo, record: &BorrowRecord) -> Result<()> {
    record.try_serialize(&mut &mut info.try_borrow_mut_data()?[..])
}

#[cfg(test)]
mod tests;
