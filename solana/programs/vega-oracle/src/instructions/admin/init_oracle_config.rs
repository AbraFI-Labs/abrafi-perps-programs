use anchor_lang::prelude::*;
use anchor_lang::solana_program::bpf_loader_upgradeable;

use crate::constants::{ACCOUNT_VERSION, ORACLE_CONFIG_SEED};
use crate::errors::OracleError;
use crate::events::OracleConfigInitialized;
use crate::program::VegaOracle;
use crate::state::OracleConfig;

#[derive(Accounts)]
pub struct InitOracleConfig<'info> {
    /// Pays the config's rent.
    #[account(mut)]
    pub payer: Signer<'info>,

    /// Must be the program's upgrade authority, so nobody can front-run the
    /// deployment and install their own admin.
    pub upgrade_authority: Signer<'info>,

    /// The config, created once.
    #[account(
        init,
        payer = payer,
        space = OracleConfig::LEN,
        seeds = [ORACLE_CONFIG_SEED],
        bump,
    )]
    pub oracle_config: Account<'info, OracleConfig>,

    /// This program (key and executable checked by `Program`).
    pub program: Program<'info, VegaOracle>,

    /// This program's ProgramData: the derivation pins it to `crate::ID`, and
    /// `Account` checks it is owned by the upgradeable loader. An immutable
    /// program (no upgrade authority) cannot be initialised.
    #[account(
        seeds = [crate::ID.as_ref()],
        bump,
        seeds::program = bpf_loader_upgradeable::ID,
        constraint = program_data.upgrade_authority_address == Some(upgrade_authority.key())
            @ OracleError::UnauthorizedUpgradeAuthority,
    )]
    pub program_data: Account<'info, ProgramData>,

    pub system_program: Program<'info, System>,
}

// Refuses the default key as admin, which nobody could sign for; one-time creation
// and the upgrade-authority gate come from the accounts context.
pub fn init_oracle_config_handler(ctx: Context<InitOracleConfig>, admin: Pubkey) -> Result<()> {
    require!(admin != Pubkey::default(), OracleError::InvalidParameter);
    ctx.accounts.oracle_config.set_inner(OracleConfig {
        version: ACCOUNT_VERSION,
        admin,
        pending_admin: Pubkey::default(),
        admin_epoch: 0,
        bump: ctx.bumps.oracle_config,
    });
    emit!(OracleConfigInitialized { admin });
    Ok(())
}
