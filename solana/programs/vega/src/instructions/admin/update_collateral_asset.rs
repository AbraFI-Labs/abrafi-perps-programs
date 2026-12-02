//! `update_collateral_asset`: change a registry entry's haircut, concentration
//! cap, price binding, deposit caps or expected freeze authority.
//!
//! The same bounds as at creation apply. A cap lowered below current holdings
//! only blocks new deposits. A new price account needs one fresh read; a new
//! expected freeze authority must be the mint's current one.
use crate::constants::VEGA_STATE_SEED;
use crate::{
    errors::{CollateralError, VegaError},
    events::CollateralAssetUpdated,
    instructions::auction::require_auction_discount,
    instructions::collateral::collateral_custody::require_fresh_oracle,
    state::{
        check_params, parse_mint, CollateralAsset, UpdateCollateralAssetParams, VegaState,
        COLLATERAL_ASSET_SEED,
    },
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
pub struct UpdateCollateralAsset<'info> {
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
    /// CHECK: the entry's mint; read for a freeze-authority update.
    #[account(address = collateral_asset.mint @ CollateralError::CollateralBinding)]
    pub mint: UncheckedAccount<'info>,
    /// CHECK: required exactly when the price binding changes; checked in the handler.
    pub oracle: Option<UncheckedAccount<'info>>,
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
    /// CHECK: any mint but the settlement mint: vega-liquidity's auction
    /// market of the mint at its canonical address (empty while none
    /// exists); checked in the handler: an enabled market's maximum discount
    /// must stay below the haircut. None for the settlement entry, which is
    /// never auctioned.
    pub auction_market: Option<UncheckedAccount<'info>>,
}

// Edits a copy and validates the merged entry before writing it, so a partial
// update cannot store out-of-bounds params; the settlement entry's price binding is fixed.
pub fn update_collateral_asset(
    ctx: Context<UpdateCollateralAsset>,
    params: UpdateCollateralAssetParams,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    let settlement = a
        .collateral_asset
        .is_settlement(a.vega_state.settlement_mint);
    // The core build has only the settlement entry (no other can be added).
    #[cfg(not(feature = "borrow-auction"))]
    require!(settlement, crate::errors::VegaError::CollateralNotFound);
    require!(
        a.collateral_asset.vega_state == a.vega_state.key(),
        CollateralError::CollateralBinding
    );
    let mut entry = (**a.collateral_asset).clone();
    if let Some(v) = params.haircut_bps {
        entry.haircut_bps = v;
    }
    if let Some(v) = params.max_account_share_bps {
        entry.max_account_share_bps = v;
    }
    if let Some(v) = params.deposit_cap {
        entry.deposit_cap = v;
    }
    if let Some(v) = params.max_per_account {
        entry.max_per_account = v;
    }
    match (params.oracle, a.oracle.as_ref()) {
        (None, None) => {}
        (Some(o), Some(oracle)) if !settlement => {
            entry.oracle = oracle.key();
            entry.oracle_owner = o.oracle_owner;
            entry.max_staleness_secs = o.max_staleness_secs;
            entry.max_conf_bps = o.max_conf_bps;
        }
        _ => return err!(CollateralError::InvalidCollateralParams),
    }
    if let Some(f) = params.freeze_authority {
        require_keys_eq!(
            *a.mint.owner,
            entry.token_program,
            CollateralError::InvalidMint
        );
        let (_, actual) = parse_mint(&a.mint.try_borrow_data()?)?;
        require!(actual == f.key, CollateralError::FreezeAuthorityMismatch);
        entry.freeze_authority = f.key;
    }
    check_params(&entry, settlement)?;
    require_auction_discount(a.auction_market.as_ref(), settlement, &entry.mint, entry.haircut_bps)?;
    if let Some(oracle) = a.oracle.as_ref() {
        require_fresh_oracle(&entry, oracle)?;
    }
    let settlement_mint = a.vega_state.settlement_mint;
    a.config.track_unthresholded(
        a.collateral_asset.lacks_threshold(settlement_mint),
        entry.lacks_threshold(settlement_mint),
    )?;
    a.collateral_asset.set_inner(entry);

    let e = &a.collateral_asset;
    emit!(CollateralAssetUpdated {
        collateral_asset: e.key(),
        mint: e.mint,
        haircut_bps: e.haircut_bps,
        max_account_share_bps: e.max_account_share_bps,
        oracle: e.oracle,
        oracle_owner: e.oracle_owner,
        max_staleness_secs: e.max_staleness_secs,
        max_conf_bps: e.max_conf_bps,
        deposit_cap: e.deposit_cap,
        max_per_account: e.max_per_account,
        freeze_authority: e.freeze_authority,
        authority: a.authority.key(),
    });
    a.config.bump_risk_epoch()?;
    Ok(())
}
