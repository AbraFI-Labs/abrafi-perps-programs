//! `accept_role`: second step of a role-key rotation, signed by the new key.
use crate::constants::VEGA_STATE_SEED;
use crate::{
    errors::SettlementError,
    events::RoleRotated,
    state::{config::*, VegaState},
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
pub struct AcceptRole<'info> {
    /// Writable because the ADL key lives on the root.
    #[account(
        mut,
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    pub new_key: Signer<'info>,
}

/// Requiring the proposed key's own signature proves the operator controls it
/// before the old key stops working.
pub fn accept_role(ctx: Context<AcceptRole>, role: Role) -> Result<()> {
    let signer = ctx.accounts.new_key.key();
    let root = &mut ctx.accounts.vega_state;
    let authority = root.authority;
    let config = &mut ctx.accounts.config;
    let (pending, proposer) = config.pending_role(role);
    require!(pending != Pubkey::default(), SettlementError::NoPendingRole);
    require_keys_eq!(signer, pending, SettlementError::UnauthorizedRole);
    // Another role may have been set to this key since the proposal. (A
    // config-authority rotation clears every role proposal, so it cannot
    // leave one pending here.)
    require!(
        config.role_key_is_distinct(
            role,
            &pending,
            &authority,
            &root.adl_authority,
        ),
        SettlementError::AuthorityRoleConflict
    );
    // A proposal belongs to the authority that made it. The rotation already
    // clears it; this keeps the rule even if a proposer is ever left behind.
    require_keys_eq!(proposer, authority, SettlementError::StaleProposal);
    let old = match role {
        Role::Settler => std::mem::replace(&mut config.settler, pending),
        Role::Pause => std::mem::replace(&mut config.pause_authority, pending),
        Role::Adl => std::mem::replace(&mut root.adl_authority, pending),
        Role::Liquidation => std::mem::replace(&mut config.liquidation_authority, pending),
        Role::ComplianceAttester => std::mem::replace(&mut config.compliance_attester, pending),
    };
    config.set_pending_role(role, Pubkey::default(), Pubkey::default());
    emit!(RoleRotated {
        role,
        old,
        new: pending
    });
    Ok(())
}
