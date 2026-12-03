use anchor_lang::prelude::*;

use crate::constants::{ACCOUNT_VERSION, REGISTRY_CONFIG_SEED};
use crate::errors::RegistryError;
use crate::events::ComplianceAuthorityProposed;
use crate::state::{RegistryConfig, Role};

#[derive(Accounts)]
pub struct ProposeComplianceAuthority<'info> {
    /// The admin; the compliance authority cannot nominate its successor.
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

/// Step 1 of a two-step rotation, the same pattern as Vega's `propose_role`.
/// A new proposal overwrites the pending one; `Pubkey::default()` cancels it.
/// The nominee must not be the current authority or hold, or be nominated
/// for, another role. It works with no authority (after a revoke): that is
/// how the admin restores one.
pub fn propose_compliance_authority_handler(
    ctx: Context<ProposeComplianceAuthority>,
    new_authority: Pubkey,
) -> Result<()> {
    let config = &mut ctx.accounts.registry_config;
    if new_authority != Pubkey::default() {
        require!(
            new_authority != config.compliance_authority,
            RegistryError::InvalidParameter
        );
    }
    require!(
        !config.conflicts(&new_authority, Role::ComplianceAuthority),
        RegistryError::RoleConflict
    );
    config.pending_compliance_authority = new_authority;
    emit!(ComplianceAuthorityProposed {
        current: config.compliance_authority,
        proposed: new_authority,
    });
    Ok(())
}
