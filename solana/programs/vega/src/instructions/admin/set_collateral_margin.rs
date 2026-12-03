//! `set_collateral_margin`: switch whether non-USDaf registry collateral counts
//! toward cross margin. Off on a new root; the config authority turns it on
//! once the collateral rules (liquidation, sale) are ready for it.
use crate::constants::VEGA_STATE_SEED;
use crate::{
    errors::VegaError,
    events::CollateralMarginSet,
    state::{config::*, VegaState},
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
pub struct SetCollateralMargin<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    #[account(constraint = authority.key() == vega_state.authority @ VegaError::Unauthorized)]
    pub authority: Signer<'info>,
}

pub fn set_collateral_margin(ctx: Context<SetCollateralMargin>, enabled: bool) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let config = &mut ctx.accounts.config;
    let old = config.collateral_margin;
    config.collateral_margin = enabled;
    emit!(CollateralMarginSet {
        config: config.key(),
        old,
        new: enabled,
        authority: ctx.accounts.authority.key()
    });
    ctx.accounts.config.bump_risk_epoch()?;
    Ok(())
}
