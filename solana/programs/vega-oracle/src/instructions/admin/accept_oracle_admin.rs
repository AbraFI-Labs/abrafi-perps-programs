use anchor_lang::prelude::*;

use crate::constants::{ACCOUNT_VERSION, ORACLE_CONFIG_SEED};
use crate::errors::OracleError;
use crate::events::OracleAdminRotated;
use crate::state::OracleConfig;

#[derive(Accounts)]
pub struct AcceptOracleAdmin<'info> {
    /// The pending admin; it proves it can sign before it holds the role.
    pub nominee: Signer<'info>,

    #[account(
        mut,
        seeds = [ORACLE_CONFIG_SEED],
        bump = oracle_config.bump,
        constraint = oracle_config.version == ACCOUNT_VERSION
            @ OracleError::UnsupportedAccountVersion,
    )]
    pub oracle_config: Account<'info, OracleConfig>,
}

/// Step 2 of a two-step rotation. The old admin loses every admin power in
/// the same instruction, and the epoch advance voids its publisher
/// nominations.
pub fn accept_oracle_admin_handler(ctx: Context<AcceptOracleAdmin>) -> Result<()> {
    let config = &mut ctx.accounts.oracle_config;
    let pending = config.pending_admin;
    require!(pending != Pubkey::default(), OracleError::NoPendingAdmin);
    require!(
        ctx.accounts.nominee.key() == pending,
        OracleError::UnauthorizedNominee
    );
    let old_admin = config.admin;
    config.admin_epoch = config
        .admin_epoch
        .checked_add(1)
        .ok_or(OracleError::MathOverflow)?;
    config.admin = pending;
    config.pending_admin = Pubkey::default();
    emit!(OracleAdminRotated {
        old_admin,
        new_admin: pending,
    });
    Ok(())
}
