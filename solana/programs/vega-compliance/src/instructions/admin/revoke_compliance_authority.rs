use anchor_lang::prelude::*;

use crate::constants::{ACCOUNT_VERSION, REGISTRY_CONFIG_SEED};
use crate::errors::RegistryError;
use crate::events::ComplianceAuthorityRevoked;
use crate::state::RegistryConfig;

#[derive(Accounts)]
pub struct RevokeComplianceAuthority<'info> {
    /// The guardian, and only the guardian.
    #[account(address = registry_config.guardian @ RegistryError::UnauthorizedGuardian)]
    pub guardian: Signer<'info>,

    #[account(
        mut,
        seeds = [REGISTRY_CONFIG_SEED],
        bump = registry_config.bump,
        constraint = registry_config.version == ACCOUNT_VERSION
            @ RegistryError::UnsupportedAccountVersion,
    )]
    pub registry_config: Account<'info, RegistryConfig>,
}

/// The emergency stop for a compromised compliance authority: the admin's
/// rotation sits behind its timelock, this does not. It empties the
/// authority and its pending nominee, so nobody sets or clears until the
/// admin proposes a new key and that key accepts. Existing records stay and
/// still restrict. The guardian names no key and touches no record.
pub fn revoke_compliance_authority_handler(ctx: Context<RevokeComplianceAuthority>) -> Result<()> {
    let config = &mut ctx.accounts.registry_config;
    let revoked_authority = config.compliance_authority;
    let dropped_nominee = config.pending_compliance_authority;
    require!(
        revoked_authority != Pubkey::default() || dropped_nominee != Pubkey::default(),
        RegistryError::NoComplianceAuthority
    );
    config.compliance_authority = Pubkey::default();
    config.pending_compliance_authority = Pubkey::default();
    emit!(ComplianceAuthorityRevoked {
        guardian: ctx.accounts.guardian.key(),
        revoked_authority,
        dropped_nominee,
    });
    Ok(())
}
