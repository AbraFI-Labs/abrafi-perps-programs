use anchor_lang::prelude::*;
use anchor_lang::solana_program::bpf_loader_upgradeable;

use crate::constants::{ACCOUNT_VERSION, REGISTRY_CONFIG_SEED};
use crate::errors::RegistryError;
use crate::events::RegistryInitialized;
use crate::program::VegaCompliance;
use crate::state::{RegistryConfig, Role};

#[derive(Accounts)]
pub struct InitializeRegistry<'info> {
    /// Pays the config's rent.
    #[account(mut)]
    pub payer: Signer<'info>,

    /// Must be the program's upgrade authority, so nobody can front-run the
    /// deployment and install their own compliance authority.
    pub upgrade_authority: Signer<'info>,

    /// The config, created once.
    #[account(
        init,
        payer = payer,
        space = RegistryConfig::LEN,
        seeds = [REGISTRY_CONFIG_SEED],
        bump,
    )]
    pub registry_config: Account<'info, RegistryConfig>,

    /// This program (key and executable checked by `Program`).
    pub program: Program<'info, VegaCompliance>,

    /// This program's ProgramData: the derivation pins it to `crate::ID`, and
    /// `Account` checks it is owned by the upgradeable loader. An immutable
    /// program (no upgrade authority) cannot be initialised.
    #[account(
        seeds = [crate::ID.as_ref()],
        bump,
        seeds::program = bpf_loader_upgradeable::ID,
        constraint = program_data.upgrade_authority_address == Some(upgrade_authority.key())
            @ RegistryError::UnauthorizedUpgradeAuthority,
    )]
    pub program_data: Account<'info, ProgramData>,

    pub system_program: Program<'info, System>,
}

/// No key may be the default key (nobody could sign for it), and the three
/// roles must be three keys: the key that writes restrictions never rotates
/// the keys, and the key that can revoke it can do nothing else.
pub fn initialize_registry_handler(
    ctx: Context<InitializeRegistry>,
    admin: Pubkey,
    compliance_authority: Pubkey,
    guardian: Pubkey,
) -> Result<()> {
    for key in [admin, compliance_authority, guardian] {
        require!(key != Pubkey::default(), RegistryError::InvalidParameter);
    }
    let config = RegistryConfig {
        version: ACCOUNT_VERSION,
        admin,
        pending_admin: Pubkey::default(),
        compliance_authority,
        pending_compliance_authority: Pubkey::default(),
        bump: ctx.bumps.registry_config,
        guardian,
        pending_guardian: Pubkey::default(),
    };
    require!(
        !config.conflicts(&admin, Role::Admin) && !config.conflicts(&guardian, Role::Guardian),
        RegistryError::RoleConflict
    );
    ctx.accounts.registry_config.set_inner(config);
    emit!(RegistryInitialized {
        admin,
        compliance_authority,
        guardian,
    });
    Ok(())
}
