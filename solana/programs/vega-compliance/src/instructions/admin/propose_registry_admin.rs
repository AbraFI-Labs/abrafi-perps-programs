use anchor_lang::prelude::*;

use crate::constants::{ACCOUNT_VERSION, REGISTRY_CONFIG_SEED};
use crate::errors::RegistryError;
use crate::events::RegistryAdminProposed;
use crate::state::{RegistryConfig, Role};

#[derive(Accounts)]
pub struct ProposeRegistryAdmin<'info> {
    /// The current admin.
    #[account(address = registry_config.admin @ RegistryError::UnauthorizedAdmin)]
    pub admin: Signer<'info>,

    #[account(
        mut,
        seeds = [REGISTRY_CONFIG_SEED],
        bump = registry_config.bump,
        constraint = registry_config.version == ACCOUNT_VERSION
            @ RegistryError::UnsupportedAccountVersion,
    )]
    pub registry_config: Account<'info, RegistryConfig>,
}

/// Step 1 of a two-step rotation. A new proposal overwrites the pending one;
/// `Pubkey::default()` cancels it. Proposing the current admin is refused (its
/// acceptance would only void the pending nominations), and so is a key that
/// holds or is nominated for another role.
pub fn propose_registry_admin_handler(
    ctx: Context<ProposeRegistryAdmin>,
    new_admin: Pubkey,
) -> Result<()> {
    let config = &mut ctx.accounts.registry_config;
    require!(new_admin != config.admin, RegistryError::InvalidParameter);
    require!(
        !config.conflicts(&new_admin, Role::Admin),
        RegistryError::RoleConflict
    );
    config.pending_admin = new_admin;
    emit!(RegistryAdminProposed {
        current: config.admin,
        proposed: new_admin,
    });
    Ok(())
}
