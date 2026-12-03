//! What the held-sale instructions share: the units an event's backing
//! release left in a mint's recovery vault for the event's `HeldClaim`
//! (`release_recovered_backing`) are sold by a Dutch sale run inside Vega,
//! one record at a time, once the event has closed.
//!
//! - `open_held_sale` (the liquidation key): starts the curve on one record
//!   while its mint sells, the curve copied from the auction market and the
//!   registry entry into the record.
//! - `buy_held_collateral` (any buyer): buys units at the curve's price; the
//!   payment pays the claim down in its order (`held_sale_waterfall`): the
//!   insurance fund, then the lenders (vega-liquidity's
//!   `recover_lender_loss`, in the same instruction), then the loss-ADL
//!   cover back to the insurance fund, and only the last unit's overshoot
//!   to the trader. No more is sold than the claim still needs.
//! - `cancel_held_sale` (the liquidation key): clears the sale while no
//!   buyer can buy it, so a later open restarts the curve.
//! - `return_held_collateral` (anyone): once nothing is owed, the record's
//!   units go back to the trader's collateral.
//! - `close_held_claim` (anyone): once every record is empty, closes the
//!   claim and every one of its records, rent back to who paid it.
//!
//! A held sale waits for the claim's event to close (`HeldEventOpen`): what
//! is owed rises only while the event is open, so the claims it pays are
//! final. It also waits while the trader is locked in a newer event or held
//! before one (`EventLocked`, `LiquidationHold`): the trader's part is cash
//! and a returned unit is collateral, and neither may change a running
//! event's snapshot.
//!
//! The curve uses vega-liquidity's `auction_math` with the record's
//! snapshot and starts at `held_curve_start`: the opening, or later once
//! anything that blocked every buyer ended: a pause (vega-liquidity's
//! `auctions_resumed_ts`, the root's `global_unpaused_ts`, the policy's
//! `sale_unpaused_ts`) or the trader's lock or hold (`FundingCash::
//! unblocked_ts`). Time nobody could buy never deepens the discount. A
//! block that ends without a time on record (the auction market disabled,
//! the price unusable) lets the liquidation key cancel the sale meanwhile
//! (`held_buy_blocked`), and the reopen restarts the curve.
use crate::{
    errors::{
        CollateralError, LiquidationError, LiquidationRecoveryError, SettlementError, VegaError,
    },
    events::HeldSaleBlock,
    instructions::collateral::collateral_custody::{resize_exact, token_amount},
    instructions::debt::debt_margin,
    spl,
    state::{
        funding::FundingCash, CollateralAsset, CollateralRecovery, FundingCollateral, HeldClaim,
        RecoveredCollateral, CLAIMANT_INSURANCE, COLLATERAL_RECOVERY_SEED,
        COLLATERAL_RECOVERY_VERSION, HELD_CLAIM_SEED, HELD_CLAIM_VERSION, PAUSE_SALE_STAGE,
        RECOVERED_COLLATERAL_SEED, RECOVERED_COLLATERAL_VERSION,
    },
};
use anchor_lang::prelude::*;
use vega_liquidity::auction_math::{curve_start, need_quantity};

/// The window a held sale or return runs in: the claim's event closed
/// (`HeldEventOpen` while it is still the trader's open event), and the
/// trader neither locked in a newer event (`EventLocked`) nor held before
/// one (`LiquidationHold`).
pub(crate) fn require_held_window(cash: &FundingCash, event_seq: u64, now: i64) -> Result<()> {
    require!(
        cash.liquidation_event_seq != event_seq,
        LiquidationRecoveryError::HeldEventOpen
    );
    cash.require_not_held(now)
}

/// When a held sale opened at `opened_ts` starts its curve at `now`: the
/// lot rule (`auction_math::curve_start`: the opening, vega-liquidity's
/// auctions back from a pause at `auctions_resumed_ts`, Vega's global pause
/// lifted or a recorded Broken settlement rate over at `vega_unpaused_ts`,
/// the later of the two), or later once the policy's sale-stage
/// pause was lifted (`sale_unpaused_ts`) or the trader's lock or hold ended
/// (`unblocked_ts`, `FundingCash::unblocked_ts`). Every input is clamped to
/// `now` and a later start only lowers the discount, so a block never
/// deepens it.
pub(crate) fn held_curve_start(
    opened_ts: i64,
    auctions_resumed_ts: i64,
    vega_unpaused_ts: i64,
    sale_unpaused_ts: i64,
    unblocked_ts: i64,
    now: i64,
) -> i64 {
    curve_start(opened_ts, auctions_resumed_ts, vega_unpaused_ts, now)
        .max(sale_unpaused_ts.max(unblocked_ts).min(now))
}

/// Why no buyer can buy a held sale's units now, when one of the blocks
/// whose end is recorded is on: the policy's sale-stage pause, the trader
/// locked in an event, or held before one. `None` when none is.
pub(crate) fn held_buy_blocked(
    pause_bits: u8,
    cash: &FundingCash,
    now: i64,
) -> Option<HeldSaleBlock> {
    if pause_bits & PAUSE_SALE_STAGE != 0 {
        Some(HeldSaleBlock::StagePaused)
    } else if cash.liquidation_event_seq != 0 {
        Some(HeldSaleBlock::TraderLocked)
    } else if cash.held(now) {
        Some(HeldSaleBlock::TraderHeld)
    } else {
        None
    }
}

/// The held claim is the event's, at its canonical address with its stored
/// bump, of this version (`HeldClaimMismatch` otherwise).
pub(crate) fn bind_held_claim(
    key: &Pubkey,
    claim: &HeldClaim,
    pool: &Pubkey,
    trader: &Pubkey,
    event_seq: u64,
) -> Result<()> {
    let canonical = Pubkey::create_program_address(
        &[
            HELD_CLAIM_SEED,
            pool.as_ref(),
            trader.as_ref(),
            &event_seq.to_le_bytes(),
            &[claim.bump],
        ],
        &crate::ID,
    )
    .map_err(|_| error!(LiquidationRecoveryError::HeldClaimMismatch))?;
    require!(
        *key == canonical
            && claim.version == HELD_CLAIM_VERSION
            && claim.trader_account == *trader
            && claim.pool == *pool
            && claim.event_seq == event_seq,
        LiquidationRecoveryError::HeldClaimMismatch
    );
    Ok(())
}

/// The record is the event's record of `mint` at its canonical address
/// (`CollateralBinding`).
pub(crate) fn bind_record(
    key: &Pubkey,
    record: &RecoveredCollateral,
    pool: &Pubkey,
    trader: &Pubkey,
    event_seq: u64,
    mint: &Pubkey,
) -> Result<()> {
    let canonical = Pubkey::create_program_address(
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
        *key == canonical
            && record.version == RECOVERED_COLLATERAL_VERSION
            && record.trader_account == *trader
            && record.pool == *pool
            && record.event_seq == event_seq
            && record.mint == *mint,
        CollateralError::CollateralBinding
    );
    Ok(())
}

/// The record's units are held for the claim (`UnitsNotHeld` while its
/// backing was not released) and it still holds some (`NothingToRecover`).
pub(crate) fn require_held_units(record: &RecoveredCollateral) -> Result<()> {
    require!(
        record.claimant == CLAIMANT_INSURANCE,
        LiquidationRecoveryError::UnitsNotHeld
    );
    require!(record.units > 0, LiquidationError::NothingToRecover);
    Ok(())
}

/// The recovery ledger of `mint` at its canonical address, for this root
/// and `token_program`, and its vault a token account of the mint owned by
/// the ledger at the ledger's vault address (`CollateralBinding`, or the
/// token account's own errors). Returns the vault's balance.
pub(crate) fn bind_recovery(
    key: &Pubkey,
    ledger: &CollateralRecovery,
    vault: &AccountInfo,
    root: &Pubkey,
    mint: &Pubkey,
    token_program: &Pubkey,
) -> Result<u64> {
    let canonical = Pubkey::create_program_address(
        &[
            COLLATERAL_RECOVERY_SEED,
            root.as_ref(),
            mint.as_ref(),
            &[ledger.bump],
        ],
        &crate::ID,
    )
    .map_err(|_| error!(CollateralError::CollateralBinding))?;
    require!(
        *key == canonical
            && ledger.version == COLLATERAL_RECOVERY_VERSION
            && ledger.vega_state == *root
            && ledger.mint == *mint
            && ledger.token_program == *token_program,
        CollateralError::CollateralBinding
    );
    // The vault's token owner first: a substituted token account is refused
    // as not the ledger's.
    let balance = token_amount(vault, token_program, *mint, *key)?;
    require_keys_eq!(
        vault.key(),
        ledger.vault,
        CollateralError::CollateralBinding
    );
    Ok(balance)
}

/// The trader's collateral list can take `mint` back: it already holds an
/// entry of it, or has room for one more (`TooManyCollateralMints`).
pub(crate) fn require_room_for_mint(list: &FundingCollateral, mint: &Pubkey) -> Result<()> {
    require!(
        list.balances.iter().any(|b| b.mint == *mint)
            || list.balances.len() < crate::state::MAX_SNAPSHOT_MINTS,
        CollateralError::TooManyCollateralMints
    );
    Ok(())
}

/// The accounts that move recovered units back to the trader.
pub(crate) struct UnitsBack<'a, 'info> {
    pub(crate) root: Pubkey,
    pub(crate) token_program: &'a AccountInfo<'info>,
    pub(crate) collateral_mint: &'a AccountInfo<'info>,
    pub(crate) collateral_vault: &'a AccountInfo<'info>,
    pub(crate) vault_authority: Pubkey,
    pub(crate) recovery_vault: &'a AccountInfo<'info>,
    pub(crate) recovery: &'a mut Account<'info, CollateralRecovery>,
    pub(crate) collateral_asset: &'a mut Account<'info, CollateralAsset>,
    pub(crate) funding_collateral: &'a mut Account<'info, FundingCollateral>,
    pub(crate) payer: &'a AccountInfo<'info>,
    pub(crate) system_program: &'a AccountInfo<'info>,
}

/// Moves `units` of `mint` from the recovery vault (holding
/// `recovery_before`, as `bind_recovery` read it) back to the collateral
/// vault and books them to the trader, the one path of the restore and the
/// held return. Classic SPL Token only (`InvalidTokenProgram`); beforehand
/// each vault must hold at least its mirror (`CustodyMismatch`: a donation
/// never blocks it), afterwards each must have moved by exactly `units`.
/// The transfer is signed by the ledger PDA; then the ledger's total falls,
/// the trader's list is credited (grown to its exact size, `payer` funding
/// the rent, when the mint's entry comes back) and the entry's custody
/// mirror rises, all by `units`. The caller checks the list has room first
/// (`require_room_for_mint`).
#[inline(never)]
pub(crate) fn return_units_to_trader(
    x: UnitsBack,
    mint: &Pubkey,
    units: u64,
    recovery_before: u64,
) -> Result<()> {
    let program = x.token_program.key();
    require!(
        program == spl::SPL_TOKEN_PROGRAM_ID,
        VegaError::InvalidTokenProgram
    );
    let ledger = x.recovery.key();
    let vault_before = token_amount(x.collateral_vault, &program, *mint, x.vault_authority)?;
    require!(
        vault_before >= x.collateral_asset.total_deposited
            && recovery_before >= x.recovery.total_units,
        SettlementError::CustodyMismatch
    );
    let bump = [x.recovery.bump];
    let seeds: &[&[u8]] = &[
        COLLATERAL_RECOVERY_SEED,
        x.root.as_ref(),
        mint.as_ref(),
        &bump,
    ];
    spl::transfer_checked_signed_by(
        x.token_program,
        x.recovery_vault,
        x.collateral_mint,
        x.collateral_vault,
        &x.recovery.to_account_info(),
        units,
        x.collateral_asset.decimals,
        seeds,
    )?;
    let vault_after = token_amount(x.collateral_vault, &program, *mint, x.vault_authority)?;
    let recovery_after = token_amount(x.recovery_vault, &program, *mint, ledger)?;
    require!(
        vault_before.checked_add(units) == Some(vault_after)
            && recovery_before.checked_sub(units) == Some(recovery_after),
        SettlementError::CustodyMismatch
    );
    x.recovery.record_out(units)?;
    if x.funding_collateral.credit(*mint, units)? {
        let len = FundingCollateral::space(x.funding_collateral.balances.len())?;
        resize_exact(
            &x.funding_collateral.to_account_info(),
            x.payer,
            x.system_program,
            len,
        )?;
    }
    x.collateral_asset.total_deposited = x
        .collateral_asset
        .total_deposited
        .checked_add(units)
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    Ok(())
}

/// What the trader's line record still shows written off
/// (`lender_loss_recorded`, USDaf atoms): the lenders' live figure, the most
/// vega-liquidity's `recover_lender_loss` accepts. The debt pool and the
/// record must be at their canonical vega-liquidity addresses
/// (`LiquidityBinding`), so nobody can zero the lenders' claim with a
/// substitute; an empty account at the record's address reads as 0.
pub(crate) fn live_lender_loss(
    debt_pool: &AccountInfo,
    record: &AccountInfo,
    settlement_mint: &Pubkey,
    trader: &Pubkey,
) -> Result<u64> {
    debt_margin::load_pool(debt_pool, settlement_mint)?;
    Ok(debt_margin::load_record(record, &debt_pool.key(), trader)?
        .map_or(0, |r| r.lender_loss_recorded))
}

/// The most units a purchase may take: what the record holds, and no more
/// than what raises `owed` at `unit` (USD per whole token after the
/// discount, 6 decimals). The units the claim does not need go back to the
/// trader by the return, never sold at a discount.
pub(crate) fn held_sale_limit(owed: u64, units: u64, unit: u64, decimals: u8) -> Result<u64> {
    need_quantity(owed, units, unit, decimals).map_err(|_| error!(VegaError::MathOverflow))
}

/// `quantity` is within what the record holds and what the claim still
/// needs (`HeldSaleQuantity`); nothing owed is `HeldClaimSettled`.
pub(crate) fn require_held_quantity(
    quantity: u64,
    owed: u64,
    units: u64,
    unit: u64,
    decimals: u8,
) -> Result<()> {
    require!(owed > 0, LiquidationRecoveryError::HeldClaimSettled);
    require!(
        quantity <= held_sale_limit(owed, units, unit, decimals)?,
        LiquidationRecoveryError::HeldSaleQuantity
    );
    Ok(())
}

#[cfg(test)]
mod tests;
