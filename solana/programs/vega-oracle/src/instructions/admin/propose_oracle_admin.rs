use anchor_lang::prelude::*;

use crate::constants::{ACCOUNT_VERSION, ORACLE_CONFIG_SEED};
use crate::errors::OracleError;
use crate::events::OracleAdminProposed;
use crate::state::OracleConfig;

#[derive(Accounts)]
pub struct ProposeOracleAdmin<'info> {
    /// The current admin.
    #[account(address = oracle_config.admin @ OracleError::UnauthorizedOracleAdmin)]
    pub admin: Signer<'info>,

    #[account(
        mut,
        seeds = [ORACLE_CONFIG_SEED],
        bump = oracle_config.bump,
        constraint = oracle_config.version == ACCOUNT_VERSION
            @ OracleError::UnsupportedAccountVersion,
    )]
    pub oracle_config: Account<'info, OracleConfig>,
}

/// Step 1 of a two-step rotation. A new proposal overwrites the pending one;
/// `Pubkey::default()` cancels it. Proposing the current admin is refused: its
/// acceptance would still advance the admin epoch and silently drop every
/// pending publisher nomination.
pub fn propose_oracle_admin_handler(
    ctx: Context<ProposeOracleAdmin>,
    new_admin: Pubkey,
) -> Result<()> {
    require!(
        new_admin != ctx.accounts.oracle_config.admin,
        OracleError::InvalidParameter
    );
    ctx.accounts.oracle_config.pending_admin = new_admin;
    emit!(OracleAdminProposed { new_admin });
    Ok(())
}
