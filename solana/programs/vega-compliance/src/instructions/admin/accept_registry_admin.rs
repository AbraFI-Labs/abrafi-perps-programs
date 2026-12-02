use anchor_lang::prelude::*;

use crate::constants::{ACCOUNT_VERSION, REGISTRY_CONFIG_SEED};
use crate::errors::RegistryError;
use crate::events::RegistryAdminRotated;
use crate::state::{RegistryConfig, Role};

#[derive(Accounts)]
pub struct AcceptRegistryAdmin<'info> {
    /// The pending admin; it proves it can sign before it holds the role.
    pub nominee: Signer<'info>,

    #[account(
        mut,
        seeds = [REGISTRY_CONFIG_SEED],
        bump = registry_config.bump,
        constraint = registry_config.version == ACCOUNT_VERSION
            @ RegistryError::UnsupportedAccountVersion,
    )]
    pub registry_config: Account<'info, RegistryConfig>,
}

/// Step 2 of a two-step rotation. The old admin loses every power in the same
/// instruction, and its pending compliance-authority and guardian
/// nominations are voided. Distinctness is checked again because the other
/// roles may have changed since the proposal.
pub fn accept_registry_admin_handler(ctx: Context<AcceptRegistryAdmin>) -> Result<()> {
    let config = &mut ctx.accounts.registry_config;
    let pending = config.pending_admin;
    require!(pending != Pubkey::default(), RegistryError::NoPendingKey);
    require!(
        ctx.accounts.nominee.key() == pending,
        RegistryError::UnauthorizedNominee
    );
    require!(
        !config.conflicts(&pending, Role::Admin),
        RegistryError::RoleConflict
    );
    let old_admin = config.admin;
    let dropped_compliance_nominee = config.pending_compliance_authority;
    let dropped_guardian_nominee = config.pending_guardian;
    config.admin = pending;
    config.pending_admin = Pubkey::default();
    config.pending_compliance_authority = Pubkey::default();
    config.pending_guardian = Pubkey::default();
    emit!(RegistryAdminRotated {
        old_admin,
        new_admin: pending,
        dropped_compliance_nominee,
        dropped_guardian_nominee,
    });
    Ok(())
}
