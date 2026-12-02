//! Reads a trader's debt-pool debt from vega-liquidity's accounts, for the
//! margin checks that count it as a liability.
//!
//! The debt lives in vega-liquidity's `BorrowRecord` at
//! `["borrow", debt_pool, trader_account]`: drawn principal plus simple
//! ACT/365 interest. It is valued with the pool's rate accumulator advanced
//! to now without writing it (`DebtPool::quote_accrual`), interest rounded
//! up, so the margin view is right even when no one has touched the pool or
//! the record for hours. While the debt pool is paused no interest runs
//! (`LiquidityConfig::interest_paused`), so a read during a pause sees the
//! debt as it stood when the pause began.
//!
//! The margin view also counts the record's reservation fee owed (rounded
//! up), and reads the line, drawn principal plus funded reservation, that
//! caps how much non-USDaf collateral counts while
//! `ProtocolConfig.collateral_recognition` is on (`math::collateral::recognized`).
//!
//! A margin check needs the trader's record when it can change the result
//! (`line_required`): the trader carries `FundingCollateral::has_debt` (the
//! line owes principal, interest or fee, or holds a reservation), or
//! recognition is on and the check counts the trader's collateral. Then the
//! check must be given the debt accounts, so a submitter cannot leave the
//! record out to make the trader look healthier; otherwise none may be given.
use anchor_lang::prelude::*;
use vega_liquidity::constants::{BORROW_RECORD_SEED, CONFIG_SEED, DEBT_POOL_SEED};
use vega_liquidity::state::{BorrowRecord, DebtPool, LiquidityConfig};

use crate::clearing::BASE_SCALE;
use crate::clearing_core::ClearingError;
use crate::errors::{CollateralError, SettlementError, VegaError};
use crate::math::collateral::recognized;
use crate::state::config::COLLATERAL_RECOGNITION_OFF;
#[cfg(feature = "borrow-auction")]
use crate::state::{BorrowConsent, BORROW_CONSENT_VERSION};

/// vega-liquidity's program ID for this build (programs/program-id-build.rs).
pub(crate) fn liquidity_program() -> Pubkey {
    vega_liquidity::ID
}

fn liquidity_pda(seeds: &[&[u8]]) -> Pubkey {
    Pubkey::find_program_address(seeds, &liquidity_program()).0
}

#[cfg(feature = "borrow-auction")]
pub(crate) fn config_address() -> Pubkey {
    liquidity_pda(&[CONFIG_SEED])
}

pub(crate) fn debt_pool_address(settlement_mint: &Pubkey) -> Pubkey {
    liquidity_pda(&[DEBT_POOL_SEED, settlement_mint.as_ref()])
}

pub(crate) fn borrow_record_address(debt_pool: &Pubkey, trader_account: &Pubkey) -> Pubkey {
    liquidity_pda(&[
        BORROW_RECORD_SEED,
        debt_pool.as_ref(),
        trader_account.as_ref(),
    ])
}

fn binding() -> Error {
    error!(SettlementError::LiquidityBinding)
}

/// The vega-liquidity PDA of `seeds` with the `bump` the account stores.
/// vega-liquidity writes each account's canonical bump when it creates it,
/// and only it can own data at its PDAs, so for an account it owns this
/// equals `find_program_address` at a fraction of the cost.
fn liquidity_pda_with(seeds: &[&[u8]], bump: u8) -> Option<Pubkey> {
    let bump = [bump];
    let mut all: Vec<&[u8]> = seeds.to_vec();
    all.push(&bump);
    Pubkey::create_program_address(&all, &liquidity_program()).ok()
}

/// vega-liquidity's config for `settlement_mint`, at its canonical address
/// (derived with the bump it stores; owner checked first).
pub(crate) fn load_config(ai: &AccountInfo, settlement_mint: &Pubkey) -> Result<LiquidityConfig> {
    require!(
        *ai.owner == liquidity_program(),
        SettlementError::LiquidityBinding
    );
    let config = LiquidityConfig::try_deserialize(&mut ai.try_borrow_data()?.as_ref())
        .map_err(|_| binding())?;
    require!(
        liquidity_pda_with(&[CONFIG_SEED], config.bump) == Some(ai.key())
            && config.settlement_mint == *settlement_mint,
        SettlementError::LiquidityBinding
    );
    Ok(config)
}

/// The debt pool of `settlement_mint` under `config`, at its canonical address.
#[cfg(feature = "borrow-auction")]
pub(crate) fn load_pool(ai: &AccountInfo, settlement_mint: &Pubkey) -> Result<DebtPool> {
    load_pool_under(ai, settlement_mint, &config_address())
}

/// `load_pool` for a caller that already loaded the config at `config`
/// (`load_config`): the pool's address is derived with the bump it stores,
/// and its config must be that one.
pub(crate) fn load_pool_under(
    ai: &AccountInfo,
    settlement_mint: &Pubkey,
    config: &Pubkey,
) -> Result<DebtPool> {
    require!(
        *ai.owner == liquidity_program(),
        SettlementError::LiquidityBinding
    );
    let pool =
        DebtPool::try_deserialize(&mut ai.try_borrow_data()?.as_ref()).map_err(|_| binding())?;
    require!(
        liquidity_pda_with(&[DEBT_POOL_SEED, settlement_mint.as_ref()], pool.bump)
            == Some(ai.key())
            && pool.config == *config
            && pool.mint == *settlement_mint,
        SettlementError::LiquidityBinding
    );
    Ok(pool)
}

/// The trader's borrow record at its canonical address: `None` while the
/// address holds no account (never borrowed, or closed after full repayment),
/// which only vega-liquidity can change. An existing record's address is
/// derived with the bump it stores; an empty one with the canonical search.
pub(crate) fn load_record(
    ai: &AccountInfo,
    debt_pool: &Pubkey,
    trader_account: &Pubkey,
) -> Result<Option<BorrowRecord>> {
    if *ai.owner == anchor_lang::system_program::ID && ai.data_is_empty() {
        require!(
            ai.key() == borrow_record_address(debt_pool, trader_account),
            SettlementError::LiquidityBinding
        );
        return Ok(None);
    }
    require!(
        *ai.owner == liquidity_program(),
        SettlementError::LiquidityBinding
    );
    let record = BorrowRecord::try_deserialize(&mut ai.try_borrow_data()?.as_ref())
        .map_err(|_| binding())?;
    let seeds: [&[u8]; 3] = [
        BORROW_RECORD_SEED,
        debt_pool.as_ref(),
        trader_account.as_ref(),
    ];
    require!(
        liquidity_pda_with(&seeds, record.bump) == Some(ai.key())
            && record.pool == *debt_pool
            && record.trader_account == *trader_account,
        SettlementError::LiquidityBinding
    );
    Ok(Some(record))
}

/// vega-liquidity's accounts for one trader's line, read before a CPI.
pub(crate) struct LineAccounts {
    pub(crate) config: LiquidityConfig,
    pub(crate) pool: DebtPool,
    pub(crate) record: Option<BorrowRecord>,
}

/// Every vega-liquidity account a line CPI passes is the canonical one for
/// `settlement_mint` and `trader_account`, and the config names this program's
/// caller PDA `caller`, so the CPI can only write this trader's line
/// (`LiquidityBinding` otherwise).
pub(crate) fn load_line_accounts(
    settlement_mint: &Pubkey,
    trader_account: &Pubkey,
    caller: &Pubkey,
    config: &AccountInfo,
    debt_pool: &AccountInfo,
    borrow_record: &AccountInfo,
) -> Result<LineAccounts> {
    let config_state = load_config(config, settlement_mint)?;
    let pool = load_pool_under(debt_pool, settlement_mint, &config.key())?;
    let record = load_record(borrow_record, &debt_pool.key(), trader_account)?;
    require!(
        config_state.vega_caller == *caller,
        SettlementError::LiquidityBinding
    );
    Ok(LineAccounts {
        config: config_state,
        pool,
        record,
    })
}

/// The trader's borrow consent at its canonical address (checked by the
/// caller's seeds): `None` while the address holds no account; otherwise it
/// must be a Vega `BorrowConsent` of this layout for `root`, `trader_account`
/// and its owner, expired or not (`Binding` otherwise).
#[cfg(feature = "borrow-auction")]
pub(crate) fn load_consent(
    ai: &AccountInfo,
    root: &Pubkey,
    trader_account: &Pubkey,
    owner: &Pubkey,
) -> Result<Option<BorrowConsent>> {
    if *ai.owner == anchor_lang::system_program::ID && ai.data_is_empty() {
        return Ok(None);
    }
    require!(*ai.owner == crate::ID, ClearingError::Binding);
    let c = BorrowConsent::try_deserialize(&mut ai.try_borrow_data()?.as_ref())
        .map_err(|_| error!(ClearingError::Binding))?;
    // The version as well as the size: a later layout of the same length
    // must not be read as this one.
    require!(
        c.version == BORROW_CONSENT_VERSION
            && c.vega_state == *root
            && c.trader_account == *trader_account
            && c.owner == *owner,
        ClearingError::Binding
    );
    Ok(Some(c))
}

/// Whether cash pool `pool` may use the line of `consent`: there is no
/// consent (nothing to bind), the line is unbound or bound to `pool`, or it
/// is `empty` (owes nothing, holds no reservation), so its next reservation
/// or draw may move it here.
#[cfg(feature = "borrow-auction")]
pub(crate) fn line_pool_usable(
    consent: Option<&BorrowConsent>,
    pool: &Pubkey,
    empty: bool,
) -> bool {
    empty || consent.is_none_or(|c| c.allows_pool(pool))
}

/// `line_pool_usable`, refusing otherwise (`LinePoolMismatch`).
#[cfg(feature = "borrow-auction")]
pub(crate) fn require_line_pool(
    consent: Option<&BorrowConsent>,
    pool: &Pubkey,
    empty: bool,
) -> Result<()> {
    require!(
        line_pool_usable(consent, pool, empty),
        crate::errors::CreditLineError::LinePoolMismatch
    );
    Ok(())
}

/// Whether the line owes nothing (principal, interest and fee to `now`) and
/// holds no reservation; no record is an empty line.
#[cfg(feature = "borrow-auction")]
pub(crate) fn line_empty(line: &LineAccounts, now: i64) -> Result<bool> {
    let Some(r) = line.record.as_ref() else {
        return Ok(true);
    };
    Ok(!line_marks_debt(
        current_owed(&line.config, &line.pool, r, now)?,
        r.reserved,
    ))
}

/// Binds the consent at `ai` (already loaded by `load_consent` as
/// `consent`) to cash pool `pool`, writing it back when that changes it.
/// The caller has checked `require_line_pool`.
#[cfg(feature = "borrow-auction")]
pub(crate) fn bind_line_pool(
    ai: &AccountInfo,
    consent: &BorrowConsent,
    pool: &Pubkey,
) -> Result<()> {
    let mut c = consent.clone();
    if c.bind_pool(pool) {
        let mut data = ai.try_borrow_mut_data()?;
        let mut out: &mut [u8] = &mut data;
        c.try_serialize(&mut out)?;
    }
    Ok(())
}

/// What a record owes for margin: principal, interest and reservation fee,
/// each to `now` and rounded up, exactly as vega-liquidity's `repay` would
/// size it at `now` (no interest or fee for paused time). Writes nothing.
pub(crate) fn current_owed(
    config: &LiquidityConfig,
    pool: &DebtPool,
    record: &BorrowRecord,
    now: i64,
) -> Result<u64> {
    let (accrual, fee) = pool.quote_line_accrual(now, config)?;
    DebtPool::record_owed_at(record, accrual.accumulator_after, fee.accumulator_after)
}

/// A trader's credit line as one cross health check counts it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LineMargin {
    /// Everything the record owes (`current_owed`), cash units.
    pub(crate) debt: u128,
    /// Drawn principal P, USDaf atoms.
    pub(crate) principal: u64,
    /// Funded undrawn reservation R, USDaf atoms.
    pub(crate) reserved: u64,
    /// `ProtocolConfig.collateral_recognition` in force.
    pub(crate) recognition: u8,
}

impl LineMargin {
    /// No record read: no debt and no line.
    pub(crate) fn none(recognition: u8) -> Self {
        Self {
            recognition,
            ..Self::default()
        }
    }

    /// The collateral credit `h` (cash units) this check counts.
    pub(crate) fn recognized(&self, h: u128) -> Result<u128> {
        recognized(h, self.principal, self.reserved, self.recognition)
    }
}

/// Whether a margin check must read the trader's line record: the trader has
/// debt, or recognition is on and the check counts the trader's non-USDaf
/// collateral (`holds_collateral`; false while `collateral_margin` is off),
/// whose credit the line then caps. Otherwise the record cannot change the
/// result: without collateral nothing is capped, and without the debt marker
/// nothing is owed.
pub(crate) fn line_required(has_debt: bool, holds_collateral: bool, recognition: u8) -> bool {
    has_debt || (recognition != COLLATERAL_RECOGNITION_OFF && holds_collateral)
}

/// The debt marker's rule (`FundingCollateral::has_debt`): the trader's line
/// record owes anything (`owed`: principal, interest and reservation fee,
/// as `current_owed` reads it) or holds a funded reservation R. A reserved
/// but undrawn line counts, because its fee runs and the margin checks must
/// read the record. Set by a reservation and a draw; cleared by a deposit or
/// a release that leaves both at 0.
#[cfg(feature = "borrow-auction")]
pub(crate) fn line_marks_debt(owed: u64, reserved: u64) -> bool {
    owed > 0 || reserved > 0
}

/// USDaf atoms as cash units (USD / 10^12), the unit of every health check.
pub(crate) fn atoms_to_cash(atoms: u64) -> Result<u128> {
    u128::from(atoms)
        .checked_mul(BASE_SCALE as u128)
        .ok_or_else(|| error!(VegaError::MathOverflow))
}

/// Each trader's line as a margin check counts it, in the order given.
///
/// `traders` holds each trader account with whether the check needs its
/// record (`line_required`). When none does, `accounts` must be empty
/// (`CollateralSetIncomplete`) and every line is `LineMargin::none`.
/// Otherwise `accounts` must be exactly vega-liquidity's config, the debt
/// pool of `settlement_mint`, then the borrow record of each such trader in the
/// order given (`DebtAccountsMismatch` for the wrong count), none a signer or
/// a program. A record address that holds no account reads as no line (the
/// trader never consented); only vega-liquidity can create one. They may be
/// writable: writability is per transaction, and a `cover_pending_loss`
/// bundled after the fill writes the pool and a record. Vega only reads them,
/// and only vega-liquidity can write them.
pub(crate) fn read_debts<const N: usize>(
    settlement_mint: &Pubkey,
    traders: [(Pubkey, bool); N],
    recognition: u8,
    accounts: &[AccountInfo],
    now: i64,
) -> Result<[LineMargin; N]> {
    let marked = traders.iter().filter(|(_, required)| *required).count();
    let mut out = [LineMargin::none(recognition); N];
    if marked == 0 {
        // The account set ends at the collateral pairs, as before any trader
        // could borrow, so an extra account keeps that refusal.
        require!(
            accounts.is_empty(),
            CollateralError::CollateralSetIncomplete
        );
        return Ok(out);
    }
    require!(
        accounts.len() == 2 + marked,
        SettlementError::DebtAccountsMismatch
    );
    for ai in accounts {
        require!(!ai.is_signer && !ai.executable, ClearingError::Dependencies);
    }
    let config = load_config(&accounts[0], settlement_mint)?;
    let pool = load_pool_under(&accounts[1], settlement_mint, &accounts[0].key())?;
    let pool_key = accounts[1].key();
    let mut records = accounts[2..].iter();
    for (i, (trader, required)) in traders.iter().enumerate() {
        if !*required {
            continue;
        }
        let ai = records
            .next()
            .ok_or_else(|| error!(SettlementError::DebtAccountsMismatch))?;
        if let Some(record) = load_record(ai, &pool_key, trader)? {
            out[i] = LineMargin {
                debt: atoms_to_cash(current_owed(&config, &pool, &record, now)?)?,
                principal: record.principal_outstanding,
                reserved: record.reserved,
                recognition,
            };
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
