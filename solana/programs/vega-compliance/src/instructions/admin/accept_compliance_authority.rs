use anchor_lang::prelude::*;

use crate::constants::{ACCOUNT_VERSION, REGISTRY_CONFIG_SEED};
use crate::errors::RegistryError;
use crate::events::ComplianceAuthorityRotated;
use crate::state::{RegistryConfig, Role};

#[derive(Accounts)]
pub struct AcceptComplianceAuthority<'info> {
    /// The pending compliance authority; it proves it can sign before it
    /// holds the role.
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

/// Step 2 of a two-step rotation. The old authority loses the role in the
/// same instruction. Distinctness from the admin is checked again because
/// the admin may have rotated since the proposal.
///
/// A restricted nominee may accept: otherwise a compromised authority could
/// block its own replacement by restricting it. Such a key can never lift
/// its own record (`clear_restriction` refuses it with `OwnRecord`).
pub fn accept_compliance_authority_handler(ctx: Context<AcceptComplianceAuthority>) -> Result<()> {
    let nominee = ctx.accounts.nominee.key();
    let config = &mut ctx.accounts.registry_config;
    let pending = config.pending_compliance_authority;
    require!(pending != Pubkey::default(), RegistryError::NoPendingKey);
    require!(nominee == pending, RegistryError::UnauthorizedNominee);
    require!(
        !config.conflicts(&pending, Role::ComplianceAuthority),
        RegistryError::RoleConflict
    );
    let old_authority = config.compliance_authority;
    config.compliance_authority = pending;
    config.pending_compliance_authority = Pubkey::default();
    emit!(ComplianceAuthorityRotated {
        old_authority,
        new_authority: pending,
    });
    Ok(())
}
