//! The one place that decides whether a call comes from Vega.
//! `set_line_authorization`, `reserve_line`, `release_line`, `draw_line`,
//! `repay`, `open_lot`, `fill_lot`, `close_lot` and `convert_lot` call
//! `require_vega_caller`; nothing else may accept Vega's authority.
//!
//! Vega signs with its data-less `["liquidity_caller"]` PDA through
//! `invoke_signed`. Only Vega can produce that signature, because the PDA is
//! derived under `VEGA_PROGRAM_ID`, a build-time constant.

use anchor_lang::prelude::*;

use crate::constants::{
    VEGA_COLLATERAL_ASSET_DISCRIMINATOR, VEGA_COLLATERAL_ASSET_HAIRCUT_OFFSET,
    VEGA_COLLATERAL_ASSET_LEN, VEGA_COLLATERAL_ASSET_SEED, VEGA_LIQUIDITY_CALLER_SEED,
    VEGA_PROGRAM_ID, VEGA_STATE_SEED, VEGA_TRADER_ACCOUNT_DISCRIMINATOR, VEGA_TRADER_ACCOUNT_LEN,
    VEGA_VAULT_AUTHORITY_SEED,
};
use crate::errors::LiquidityError;
use crate::state::LiquidityConfig;

/// Vega's caller PDA for this build.
pub fn vega_caller_address() -> Pubkey {
    Pubkey::find_program_address(&[VEGA_LIQUIDITY_CALLER_SEED], &VEGA_PROGRAM_ID).0
}

/// Vega's vault authority PDA for this build.
pub fn vega_vault_authority_address() -> Pubkey {
    Pubkey::find_program_address(&[VEGA_VAULT_AUTHORITY_SEED], &VEGA_PROGRAM_ID).0
}

/// Refuses unless `caller` signed and is the caller PDA stored at
/// `initialize`.
pub fn require_vega_caller(config: &LiquidityConfig, caller: &AccountInfo) -> Result<()> {
    require!(caller.is_signer, LiquidityError::InvalidCaller);
    require!(
        caller.key() == config.vega_caller && config.vega_caller != Pubkey::default(),
        LiquidityError::InvalidCaller
    );
    Ok(())
}

/// Refuses unless `account` is a Vega `TraderAccount`: owned by Vega, with
/// its discriminator and allocated size. `set_line_authorization`,
/// `draw_line` and `open_lot` use it: a line record and a lot are keyed by
/// this account, so they can only ever exist for a real Vega trader.
pub fn require_vega_trader_account(account: &AccountInfo) -> Result<()> {
    require_vega_trader_account_kind(account)?;
    require!(
        account.data_len() == VEGA_TRADER_ACCOUNT_LEN,
        LiquidityError::InvalidTraderAccount
    );
    Ok(())
}

/// Owner and discriminator only, without the size. `repay` uses it: the
/// record's seeds already bind the trader, and a later change to Vega's
/// account size must never lock repayment.
pub fn require_vega_trader_account_kind(account: &AccountInfo) -> Result<()> {
    require!(
        account.owner == &VEGA_PROGRAM_ID,
        LiquidityError::InvalidTraderAccount
    );
    let data = account.try_borrow_data()?;
    require!(
        data.len() >= 8 && data[..8] == VEGA_TRADER_ACCOUNT_DISCRIMINATOR,
        LiquidityError::InvalidTraderAccount
    );
    Ok(())
}

/// Vega's collateral registry entry address of `mint` for this build.
pub fn vega_collateral_asset_address(mint: &Pubkey) -> Pubkey {
    let root = Pubkey::find_program_address(&[VEGA_STATE_SEED], &VEGA_PROGRAM_ID).0;
    Pubkey::find_program_address(
        &[VEGA_COLLATERAL_ASSET_SEED, root.as_ref(), mint.as_ref()],
        &VEGA_PROGRAM_ID,
    )
    .0
}

/// The margin haircut Vega's registry gives `mint`, read from `account`,
/// which must be the entry's canonical address: `None` while nothing is
/// registered there (a system-owned empty account), the haircut of a Vega
/// `CollateralAsset` of the expected size and discriminator otherwise.
/// Anything else at that address is refused (`InvalidCollateralEntry`), so
/// the admin cannot hide a registered haircut by passing another account.
pub fn vega_collateral_haircut(account: &AccountInfo, mint: &Pubkey) -> Result<Option<u16>> {
    require_keys_eq!(
        account.key(),
        vega_collateral_asset_address(mint),
        LiquidityError::InvalidCollateralEntry
    );
    if account.owner == &anchor_lang::system_program::ID && account.data_is_empty() {
        return Ok(None);
    }
    require!(
        account.owner == &VEGA_PROGRAM_ID && account.data_len() == VEGA_COLLATERAL_ASSET_LEN,
        LiquidityError::InvalidCollateralEntry
    );
    let data = account.try_borrow_data()?;
    require!(
        data[..8] == VEGA_COLLATERAL_ASSET_DISCRIMINATOR,
        LiquidityError::InvalidCollateralEntry
    );
    let at = VEGA_COLLATERAL_ASSET_HAIRCUT_OFFSET;
    Ok(Some(u16::from_le_bytes([data[at], data[at + 1]])))
}

#[cfg(test)]
mod tests;
