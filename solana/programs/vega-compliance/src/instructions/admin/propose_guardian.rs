use anchor_lang::prelude::*;

use crate::constants::{ACCOUNT_VERSION, REGISTRY_CONFIG_SEED};
use crate::errors::RegistryError;
use crate::events::GuardianProposed;
use crate::state::{RegistryConfig, Role};

#[derive(Accounts)]
pub struct ProposeGuardian<'info> {
    /// The admin; the guardian cannot nominate its successor.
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
/// `Pubkey::default()` cancels it. The nominee must not be the current
/// guardian or hold, or be nominated for, another role.
pub fn propose_guardian_handler(ctx: Context<ProposeGuardian>, new_guardian: Pubkey) -> Result<()> {
    let config = &mut ctx.accounts.registry_config;
    require!(
        new_guardian != config.guardian,
        RegistryError::InvalidParameter
    );
    require!(
        !config.conflicts(&new_guardian, Role::Guardian),
        RegistryError::RoleConflict
    );
    config.pending_guardian = new_guardian;
    emit!(GuardianProposed {
        current: config.guardian,
        proposed: new_guardian,
    });
    Ok(())
}
