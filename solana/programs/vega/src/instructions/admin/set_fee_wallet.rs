//! `set_fee_wallet`: the config authority replaces the external fee wallet
//! every protocol fee is sent to. The config authority's multisig time lock
//! is the notice. It moves no money, so it is not paused.
use crate::constants::{PROTOCOL_CONFIG_SEED, VEGA_STATE_SEED};
use crate::{
    errors::{SettlementError, VegaError},
    events::FeeWalletSet,
    instructions::settlement::fee_wallet::require_valid_fee_wallet,
    state::{config::ProtocolConfig, VegaState},
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
pub struct SetFeeWallet<'info> {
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
    /// CHECK: the new fee wallet; `require_valid_fee_wallet` requires an
    /// initialised, unfrozen classic SPL Token account of the settlement mint,
    /// not owned by a Vega or vega-liquidity authority, nor a protocol vault.
    pub fee_wallet: UncheckedAccount<'info>,
    #[account(constraint = authority.key() == vega_state.authority @ VegaError::Unauthorized)]
    pub authority: Signer<'info>,
}

/// Refuses the current wallet (`FeeWalletUnchanged`) and a wallet that
/// cannot receive (`FeeWalletInvalid`). Fees held while the old wallet could
/// not receive go to the new one with the next `send_held_fees`.
pub fn set_fee_wallet(ctx: Context<SetFeeWallet>) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    let new = a.fee_wallet.key();
    let old = a.config.fee_wallet;
    require!(new != old, SettlementError::FeeWalletUnchanged);
    require_valid_fee_wallet(
        &a.fee_wallet.to_account_info(),
        &a.vega_state.settlement_mint,
        &a.vega_state.key(),
        &a.config.key(),
    )?;
    a.config.fee_wallet = new;
    emit!(FeeWalletSet {
        old,
        new,
        authority: a.authority.key(),
    });
    Ok(())
}
