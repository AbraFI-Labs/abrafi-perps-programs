//! Pure checks shared by the credit-line handlers and by Vega, which calls
//! them before a CPI to learn whether the call would succeed. A refusal here
//! is a business "unavailable" (paused, disabled, short of cash, ...) that
//! Vega turns into "leave the loss pending" instead of aborting its
//! transaction.
//! No accounts, no clock reads: callers pass deserialised state and `now`.

use anchor_lang::prelude::*;

use crate::errors::LiquidityError;
use crate::instructions::DrawReason;
use crate::math::{Accrual, FeeAccrual};
use crate::state::{BorrowRecord, DebtPool, LiquidityConfig};
use crate::token::{TokenAccountInfo, ACCOUNT_STATE_INITIALIZED};

/// A line record's amounts after a quoted change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineState {
    pub authorized_limit: u64,
    pub reserved: u64,
    pub consumed: u64,
    pub released_never_drawn: u64,
    pub principal_outstanding: u64,
    /// Everything the record owes after the change, rounded up: principal,
    /// interest and reservation fee.
    pub owed: u64,
}

/// The pool's line totals after a quoted change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolLineState {
    pub cash: u64,
    pub total_reserved: u64,
    pub total_principal: u64,
    pub total_consumed: u64,
}

/// What a reserve, release or draw would do: the accruals it writes first
/// and the post-state it leaves, computed with the same ledger methods the
/// handlers run (`DebtPool::record_reserve`, `record_release`, `record_draw`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineQuote {
    pub accrual: Accrual,
    pub fee_accrual: FeeAccrual,
    pub record: LineState,
    pub pool: PoolLineState,
}

fn require_record_binding(
    record: &BorrowRecord,
    pool_key: &Pubkey,
    trader_account: &Pubkey,
) -> Result<()> {
    require!(
        record.pool == *pool_key && record.trader_account == *trader_account,
        LiquidityError::RecordMismatch
    );
    Ok(())
}

/// Accrues copies of `pool` and `record` to `now`, applies `change`, and
/// reports the result. The caller's state is never written.
fn quote_change(
    config: &LiquidityConfig,
    pool: &DebtPool,
    record: &BorrowRecord,
    now: i64,
    change: impl FnOnce(&mut DebtPool, &mut BorrowRecord) -> Result<()>,
) -> Result<LineQuote> {
    let (accrual, fee_accrual) = pool.quote_line_accrual(now, config)?;
    let mut p = pool.clone();
    let mut r = record.clone();
    p.apply_line_accrual(&accrual, &fee_accrual)?;
    change(&mut p, &mut r)?;
    Ok(LineQuote {
        accrual,
        fee_accrual,
        record: LineState {
            authorized_limit: r.authorized_limit,
            reserved: r.reserved,
            consumed: r.consumed,
            released_never_drawn: r.released_never_drawn,
            principal_outstanding: r.principal_outstanding,
            owed: p.record_owed(&r)?,
        },
        pool: PoolLineState {
            cash: p.cash,
            total_reserved: p.total_reserved,
            total_principal: p.total_principal,
            total_consumed: p.total_consumed,
        },
    })
}

/// Decides whether `reserve_line(amount, consent_seq)` would succeed and
/// what it would leave.
///
/// Checks, in order: interface version (10005); the record belongs to this
/// pool and trader (10015); `consent_seq` is the record's (10050); global
/// pause, debt pause, borrow flag, configured rate, reserve flag (10006,
/// 10007, 10017, 10049), so nothing is reserved that could not be drawn;
/// `amount > 0` (10010);
/// then, after accruing: consumed + reserved + amount (+ released never
/// drawn while re-reservation is off) within the authorized limit (10045);
/// the per-record cap on reserved + consumed when set (10013); the pool's
/// total reservations within its cash (10047).
#[allow(clippy::too_many_arguments)]
pub fn reserve_quote(
    config: &LiquidityConfig,
    pool_key: &Pubkey,
    pool: &DebtPool,
    trader_account: &Pubkey,
    record: &BorrowRecord,
    interface_version: u16,
    amount: u64,
    consent_seq: u64,
    now: i64,
) -> Result<LineQuote> {
    require!(
        interface_version == config.interface_version,
        LiquidityError::InterfaceVersionMismatch
    );
    require_record_binding(record, pool_key, trader_account)?;
    require!(
        consent_seq == record.consent_seq,
        LiquidityError::StaleConsent
    );
    config.require_reserve_open()?;
    require!(amount > 0, LiquidityError::ZeroAmount);
    let line = config.line_params;
    quote_change(config, pool, record, now, |p, r| {
        p.record_reserve(r, amount, &line)
    })
}

/// Decides whether `release_line(amount)` would succeed and what it would
/// leave. No pause or flag blocks a release: it only frees pool cash.
///
/// Checks, in order: interface version (10005); the record belongs to this
/// pool and trader (10015); `amount > 0` (10010); `amount <= reserved` (10048).
#[allow(clippy::too_many_arguments)]
pub fn release_quote(
    config: &LiquidityConfig,
    pool_key: &Pubkey,
    pool: &DebtPool,
    trader_account: &Pubkey,
    record: &BorrowRecord,
    interface_version: u16,
    amount: u64,
    now: i64,
) -> Result<LineQuote> {
    require!(
        interface_version == config.interface_version,
        LiquidityError::InterfaceVersionMismatch
    );
    require_record_binding(record, pool_key, trader_account)?;
    require!(amount > 0, LiquidityError::ZeroAmount);
    require!(
        amount <= record.reserved,
        LiquidityError::ReservationExceeded
    );
    let re_reserve = config.line_params.re_reserve_released;
    quote_change(config, pool, record, now, |p, r| {
        p.record_release(r, amount, re_reserve)
    })
}

/// Decides whether `draw_line(amount, consent_seq)` would succeed and what
/// it would leave. `pool_vault` is the pool's vault as read (any state).
///
/// Checks, in order: interface version (10005); pool vault not frozen
/// (10029) and holding at least the tracked cash (10041); the record belongs
/// to this pool and trader (10015); `consent_seq` is the record's (10050);
/// global pause, debt pause, borrow flag, configured rate (10006, 10007,
/// 10017); for a `LiquidationLoss` draw, the liquidation hook (10009), off
/// until the admin switches it on; `amount > 0` (10010); `amount >= min_borrow` unless it is the
/// whole reservation, so the last dust can be drawn (10011);
/// `amount <= reserved` (10048); `amount <= cash` (10012).
#[allow(clippy::too_many_arguments)]
pub fn draw_quote(
    config: &LiquidityConfig,
    pool_key: &Pubkey,
    pool: &DebtPool,
    trader_account: &Pubkey,
    record: &BorrowRecord,
    interface_version: u16,
    amount: u64,
    consent_seq: u64,
    reason: DrawReason,
    pool_vault: &TokenAccountInfo,
    now: i64,
) -> Result<LineQuote> {
    require!(
        interface_version == config.interface_version,
        LiquidityError::InterfaceVersionMismatch
    );
    require!(
        pool_vault.state == ACCOUNT_STATE_INITIALIZED,
        LiquidityError::InvalidTokenAccount
    );
    pool.require_vault_covers_cash(pool_vault.amount)?;
    require_record_binding(record, pool_key, trader_account)?;
    require!(
        consent_seq == record.consent_seq,
        LiquidityError::StaleConsent
    );
    config.require_borrow_open()?;
    if reason == DrawReason::LiquidationLoss {
        config.require_liquidation_use()?;
    }
    require!(amount > 0, LiquidityError::ZeroAmount);
    require!(
        amount >= config.debt_params.min_borrow || amount == record.reserved,
        LiquidityError::BelowMinBorrow
    );
    require!(
        amount <= record.reserved,
        LiquidityError::ReservationExceeded
    );
    // Holds while the pool invariant does (reservations never exceed cash);
    // checked so a broken invariant refuses instead of lending.
    require!(amount <= pool.cash, LiquidityError::InsufficientPoolCash);
    quote_change(config, pool, record, now, |p, r| p.record_draw(r, amount))
}

#[cfg(test)]
mod tests;
