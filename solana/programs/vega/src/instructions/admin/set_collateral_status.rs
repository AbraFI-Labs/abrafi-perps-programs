//! `set_collateral_status`: move a registry entry between Active,
//! WithdrawOnly and Disabled (`CollateralStatus::can_become`). A move that
//! makes the token count again (to Active, or Disabled to WithdrawOnly)
//! re-checks the mint's precision and that its freeze authority is still the
//! one the entry expects; other moves never read the mint.
use crate::constants::VEGA_STATE_SEED;
use crate::{
    errors::{CollateralError, VegaError},
    events::CollateralStatusChanged,
    state::{screen_mint, CollateralAsset, CollateralStatus, VegaState, COLLATERAL_ASSET_SEED},
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
pub struct SetCollateralStatus<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
        seeds = [COLLATERAL_ASSET_SEED, vega_state.key().as_ref(), collateral_asset.mint.as_ref()],
        bump = collateral_asset.bump,
    )]
    pub collateral_asset: Box<Account<'info, CollateralAsset>>,
    /// CHECK: the entry's mint; its owner, precision and freeze authority are
    /// read when the token starts to count again.
    #[account(address = collateral_asset.mint @ CollateralError::CollateralBinding)]
    pub mint: UncheckedAccount<'info>,
    #[account(constraint = authority.key() == vega_state.authority @ VegaError::Unauthorized)]
    pub authority: Signer<'info>,
    /// Writable: the change advances `risk_epoch`, so a health snapshot
    /// read under the old setting is refused.
    #[account(
        mut,
        seeds = [crate::constants::PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, crate::state::config::ProtocolConfig>>,
}

pub fn set_collateral_status(
    ctx: Context<SetCollateralStatus>,
    status: CollateralStatus,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    // The core build has only the settlement entry (no other can be added).
    #[cfg(not(feature = "borrow-auction"))]
    require!(
        a.collateral_asset.is_settlement(a.vega_state.settlement_mint),
        crate::errors::VegaError::CollateralNotFound
    );
    require!(
        a.collateral_asset.vega_state == a.vega_state.key(),
        CollateralError::CollateralBinding
    );
    let old = a.collateral_asset.status;
    require!(
        old.can_become(status),
        CollateralError::InvalidStatusTransition
    );
    // A move that makes the token count again (back to Active, or out of
    // Disabled) re-screens the mint: precision and expected freeze authority.
    if status == CollateralStatus::Active || old == CollateralStatus::Disabled {
        require_keys_eq!(
            *a.mint.owner,
            a.collateral_asset.token_program,
            CollateralError::InvalidMint
        );
        screen_mint(
            &a.mint.try_borrow_data()?,
            a.collateral_asset.decimals,
            a.collateral_asset.freeze_authority,
        )?;
    }
    let settlement_mint = a.vega_state.settlement_mint;
    let before = a.collateral_asset.lacks_threshold(settlement_mint);
    a.collateral_asset.status = status;
    a.config
        .track_unthresholded(before, a.collateral_asset.lacks_threshold(settlement_mint))?;
    emit!(CollateralStatusChanged {
        collateral_asset: a.collateral_asset.key(),
        mint: a.collateral_asset.mint,
        old,
        new: status,
        authority: a.authority.key(),
    });
    a.config.bump_risk_epoch()?;
    Ok(())
}
