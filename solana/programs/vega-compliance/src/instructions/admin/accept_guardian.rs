use anchor_lang::prelude::*;

use crate::constants::{ACCOUNT_VERSION, REGISTRY_CONFIG_SEED};
use crate::errors::RegistryError;
use crate::events::GuardianRotated;
use crate::state::{RegistryConfig, Role};

#[derive(Accounts)]
pub struct AcceptGuardian<'info> {
    /// The pending guardian; it proves it can sign before it holds the role.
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

/// Step 2 of a two-step rotation. The old guardian loses the revoke power in
/// the same instruction. Distinctness is checked again because the other
/// roles may have changed since the proposal.
pub fn accept_guardian_handler(ctx: Context<AcceptGuardian>) -> Result<()> {
    let config = &mut ctx.accounts.registry_config;
    let pending = config.pending_guardian;
    require!(pending != Pubkey::default(), RegistryError::NoPendingKey);
    require!(
        ctx.accounts.nominee.key() == pending,
        RegistryError::UnauthorizedNominee
    );
    require!(
        !config.conflicts(&pending, Role::Guardian),
        RegistryError::RoleConflict
    );
    let old_guardian = config.guardian;
    config.guardian = pending;
    config.pending_guardian = Pubkey::default();
    emit!(GuardianRotated {
        old_guardian,
        new_guardian: pending,
    });
    Ok(())
}
