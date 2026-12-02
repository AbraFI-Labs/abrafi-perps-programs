//! `remove_collateral_asset`: close a disabled, empty registry entry and its
//! vault. Nothing may be deposited and the vault must hold no tokens (a
//! donation blocks removal). The settlement entry is never removed: the pooled
//! USDaf deposit and withdrawal need it.
use crate::constants::{VAULT_AUTHORITY_SEED, VEGA_STATE_SEED};
use crate::{
    errors::{CollateralError, VegaError},
    events::CollateralAssetRemoved,
    instructions::collateral::collateral_custody::token_amount,
    spl,
    state::{CollateralAsset, CollateralStatus, VegaState, COLLATERAL_ASSET_SEED},
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
pub struct RemoveCollateralAsset<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
        close = receiver,
        seeds = [COLLATERAL_ASSET_SEED, vega_state.key().as_ref(), collateral_asset.mint.as_ref()],
        bump = collateral_asset.bump,
    )]
    pub collateral_asset: Box<Account<'info, CollateralAsset>>,
    /// CHECK: the entry's vault; emptiness checked in the handler.
    #[account(
        mut,
        address = collateral_asset.vault @ CollateralError::CollateralBinding,
    )]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: Vega's token authority PDA, bound by its seeds (`[VAULT_AUTHORITY_SEED]`);
    /// it owns the entry's vault and signs the vault's close.
    #[account(
        seeds = [VAULT_AUTHORITY_SEED],
        bump,
    )]
    pub vault_authority: UncheckedAccount<'info>,
    /// CHECK: must be the entry's token program.
    #[account(
        address = collateral_asset.token_program @ VegaError::InvalidTokenProgram,
        executable,
    )]
    pub token_program: UncheckedAccount<'info>,
    #[account(constraint = authority.key() == vega_state.authority @ VegaError::Unauthorized)]
    pub authority: Signer<'info>,
    /// CHECK: receives the entry's and the vault's rent.
    #[account(mut)]
    pub receiver: UncheckedAccount<'info>,
    /// Writable: the change advances `risk_epoch`, so a health snapshot
    /// read under the old setting is refused.
    #[account(
        mut,
        seeds = [crate::constants::PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, crate::state::config::ProtocolConfig>>,
}

pub fn remove_collateral_asset(ctx: Context<RemoveCollateralAsset>) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    let e = &a.collateral_asset;
    require!(
        e.vega_state == a.vega_state.key(),
        CollateralError::CollateralBinding
    );
    require!(
        !e.is_settlement(a.vega_state.settlement_mint),
        CollateralError::SettlementAssetRoute
    );
    require!(
        e.status == CollateralStatus::Disabled,
        CollateralError::AssetNotDisabled
    );
    require!(
        a.receiver.key() != e.key() && a.receiver.key() != a.vault.key(),
        CollateralError::CollateralBinding
    );
    let held = token_amount(&a.vault, &e.token_program, e.mint, a.vault_authority.key())?;
    require!(
        e.total_deposited == 0 && held == 0,
        CollateralError::AssetStillHeld
    );
    spl::close_account_signed(
        &a.token_program.to_account_info(),
        &a.vault.to_account_info(),
        &a.receiver.to_account_info(),
        &a.vault_authority.to_account_info(),
        ctx.bumps.vault_authority,
    )?;
    emit!(CollateralAssetRemoved {
        collateral_asset: e.key(),
        mint: e.mint,
        vault: a.vault.key(),
        receiver: a.receiver.key(),
        authority: a.authority.key(),
    });
    // Only a Disabled entry is removed, and a Disabled entry is never
    // counted, so this is a no-op kept for the rule's single path.
    a.config
        .track_unthresholded(e.lacks_threshold(a.vega_state.settlement_mint), false)?;
    a.config.bump_risk_epoch()?;
    Ok(())
}
