//! What `reserve_credit_line` and `release_credit_line` share (and
//! `cover_pending_loss`, for its reassessment reservation): the binding of
//! the root, cash pool and trader, the two vega-liquidity CPIs, the read
//! back of the line record, and the pure target, floor and margin rules.
//!
//! Both are settler instructions that move no USDaf: a reservation sets pool
//! cash aside for the trader's line inside vega-liquidity, and a release
//! gives it back. vega-liquidity checks the line's own bounds (consent
//! version, authorization, per-record cap, pool cash, flags) and its refusal
//! fails the instruction with its own code.
//!
//! Built only with the auction and the line (`debt/mod.rs`).
use crate::clearing_core::ClearingError;
use crate::errors::{CreditLineError, VegaError};
use crate::state::{FundingCollateral, TraderAccount, VegaState};
use vega_liquidity::constants::{INTERFACE_VERSION, VEGA_LIQUIDITY_CALLER_SEED};
use vega_liquidity::instructions::{ReleaseLineArgs, ReserveLineArgs, ReserveReason};
use crate::clearing::BASE_SCALE;
use crate::instructions::collateral::collateral_value::require_collateral_list;
use crate::instructions::debt::debt_margin;
use crate::instructions::settlement::funded_health::CrossMargin;
use crate::state::funding::CashPool;
use anchor_lang::prelude::*;

/// The root is a supported funded root, the pool is its USDaf cash pool
/// of `epoch`, and the trader and its collateral list belong to both, so a
/// settler cannot name another epoch's pool for this trader.
pub(crate) fn bind_line_root(
    root: &Account<VegaState>,
    pool: &Account<CashPool>,
    trader: &Account<TraderAccount>,
    list: &FundingCollateral,
    epoch: u64,
) -> Result<()> {
    require!(
        pool.epoch == epoch
            && pool.version == crate::state::funding::CASH_POOL_VERSION
            && pool.units == 1
            && pool.vega_state == root.key()
            && pool.quote_mint == root.settlement_mint
            && trader.vega_state == root.key(),
        ClearingError::Binding
    );
    require_collateral_list(list, pool.key(), epoch, trader.key())
}

/// The accounts both line CPIs take, in vega-liquidity's order.
pub(crate) struct LineCpi<'a, 'info> {
    pub(crate) program: &'a AccountInfo<'info>,
    pub(crate) config: &'a AccountInfo<'info>,
    pub(crate) caller: &'a AccountInfo<'info>,
    pub(crate) caller_bump: u8,
    pub(crate) debt_pool: &'a AccountInfo<'info>,
    pub(crate) trader_account: &'a AccountInfo<'info>,
    pub(crate) borrow_record: &'a AccountInfo<'info>,
}

impl<'info> LineCpi<'_, 'info> {
    /// vega-liquidity declares its caller as an unchecked account and checks
    /// the signature itself, so its generated client would pass the caller
    /// unsigned: the caller's meta is marked signer here, and Vega's caller
    /// PDA signs.
    fn invoke(&self, data: Vec<u8>) -> Result<()> {
        use anchor_lang::solana_program::instruction::{AccountMeta, Instruction};
        let ix = Instruction {
            program_id: vega_liquidity::ID,
            accounts: vec![
                AccountMeta::new_readonly(self.config.key(), false),
                AccountMeta::new_readonly(self.caller.key(), true),
                AccountMeta::new(self.debt_pool.key(), false),
                AccountMeta::new_readonly(self.trader_account.key(), false),
                AccountMeta::new(self.borrow_record.key(), false),
            ],
            data,
        };
        let infos = [
            self.config.clone(),
            self.caller.clone(),
            self.debt_pool.clone(),
            self.trader_account.clone(),
            self.borrow_record.clone(),
            self.program.clone(),
        ];
        let seeds: &[&[u8]] = &[VEGA_LIQUIDITY_CALLER_SEED, &[self.caller_bump]];
        anchor_lang::solana_program::program::invoke_signed(&ix, &infos, &[seeds])
            .map_err(Into::into)
    }

    /// `reserve_line(amount)` for the consent version Vega checked, with
    /// the reason vega-liquidity records (a pre-trade reservation or a
    /// settlement reassessment).
    #[inline(never)]
    pub(crate) fn reserve(
        &self,
        amount: u64,
        consent_seq: u64,
        reason: ReserveReason,
    ) -> Result<()> {
        use anchor_lang::InstructionData;
        self.invoke(
            vega_liquidity::instruction::ReserveLine {
                args: ReserveLineArgs {
                    interface_version: INTERFACE_VERSION,
                    amount,
                    consent_seq,
                    reason,
                },
            }
            .data(),
        )
    }

    /// `release_line(amount)`.
    #[inline(never)]
    pub(crate) fn release(&self, amount: u64) -> Result<()> {
        use anchor_lang::InstructionData;
        self.invoke(
            vega_liquidity::instruction::ReleaseLine {
                args: ReleaseLineArgs {
                    interface_version: INTERFACE_VERSION,
                    amount,
                },
            }
            .data(),
        )
    }

    /// Reads the record back after the CPI: it must hold exactly `target`
    /// reserved (`CreditLineMismatch`).
    #[inline(never)]
    pub(crate) fn require_reserved(&self, target: u64) -> Result<()> {
        let record = debt_margin::load_record(
            self.borrow_record,
            &self.debt_pool.key(),
            &self.trader_account.key(),
        )?
        .ok_or_else(|| error!(CreditLineError::CreditLineMismatch))?;
        require!(
            record.reserved == target,
            CreditLineError::CreditLineMismatch
        );
        Ok(())
    }
}

/// The reservation increase that raises R from `reserved` to `target`:
/// `target` must be above R (`NothingToReserve`; a resent reservation finds
/// R already at its target, so it cannot reserve twice) and the increase at
/// least `min_step` unless that is 0 (`ReserveStepTooSmall`).
pub(crate) fn reserve_amount(reserved: u64, target: u64, min_step: u64) -> Result<u64> {
    require!(target > reserved, CreditLineError::NothingToReserve);
    let amount = target - reserved;
    require!(
        min_step == 0 || amount >= min_step,
        CreditLineError::ReserveStepTooSmall
    );
    Ok(amount)
}

/// The release that lowers R from `reserved` to `target` (`NothingToRelease`
/// unless `target` is below R).
pub(crate) fn release_amount(reserved: u64, target: u64) -> Result<u64> {
    require!(target < reserved, CreditLineError::NothingToRelease);
    Ok(reserved - target)
}

/// The funding floor, in USDaf atoms: the trader's uncovered cross loss
/// `owed` (cash units; cross cash only, because the line backs cross margin
/// and a draw covers only the cross loss, as in `cover_pending_loss`), rounded
/// up to whole atoms, because a realized loss not yet drawn must keep the
/// reservation that can fund it. While the consent is absent or expired no
/// draw can use R, so there is no floor (0).
pub(crate) fn release_floor(owed: u128, consent_live: bool) -> Result<u64> {
    if !consent_live {
        return Ok(0);
    }
    let scale = BASE_SCALE as u128;
    u64::try_from(owed / scale + u128::from(owed % scale != 0))
        .map_err(|_| error!(VegaError::MathOverflow))
}

/// The funding floor of a trader whose cross cash is `cash`, its shares
/// valued at `rate` (the release reads the protective rate): the uncovered
/// loss after the shares count at that rate, rounded up to whole atoms
/// (`release_floor`). Below par the same shares cover less of a USD loss,
/// so the floor is higher than at par.
pub(crate) fn release_floor_at(
    cash: &crate::state::funding::FundingCash,
    rate: u64,
    consent_live: bool,
) -> Result<u64> {
    let at_rate = crate::instructions::liquidation::rate_paths::usd_state(cash, rate)?;
    release_floor(
        crate::state::exact_debt(at_rate.cash_numerator, at_rate.remainder)?,
        consent_live,
    )
}

/// The release's two on-chain tests, in order: R stays at or above the
/// funding floor (`ReleaseBelowFloor`); then cross equity with R at the
/// target meets cross initial margin (`ReleaseFailsMargin`). Either failing
/// keeps R (by rule: an account that fails the margin-health threshold keeps its
/// reservation), even when the release would not change equity. The
/// settler's modeled funding test is off chain.
pub(crate) fn require_release_allowed(target: u64, floor: u64, margin: CrossMargin) -> Result<()> {
    require!(target >= floor, CreditLineError::ReleaseBelowFloor);
    require!(
        margin.equity >= margin.required,
        CreditLineError::ReleaseFailsMargin
    );
    Ok(())
}

#[cfg(test)]
mod tests;
