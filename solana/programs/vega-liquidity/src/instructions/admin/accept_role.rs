use anchor_lang::prelude::*;

use crate::constants::CONFIG_SEED;
use crate::errors::LiquidityError;
use crate::events::{RoleChanged, RoleProposed};
use crate::state::{LiquidityConfig, Role};

#[derive(Accounts)]
pub struct AcceptRole<'info> {
    #[account(
        mut,
        seeds = [CONFIG_SEED],
        bump = config.bump,
    )]
    pub config: Account<'info, LiquidityConfig>,

    /// The proposed key; it proves it can sign before it holds the role.
    pub new_authority: Signer<'info>,
}

/// Step 2 of a two-step rotation.
pub fn accept_role_handler(ctx: Context<AcceptRole>, role: Role) -> Result<()> {
    let config = &mut ctx.accounts.config;
    let pending = config.pending_role_key(role);
    require!(pending != Pubkey::default(), LiquidityError::NoPendingRole);
    require!(
        ctx.accounts.new_authority.key() == pending,
        LiquidityError::Unauthorized
    );
    // Another role may have rotated since the proposal.
    config.require_role_key_allowed(role, pending)?;
    let old = config.role_key(role);
    config.set_role_key(role, pending);
    config.set_pending_role_key(role, Pubkey::default());
    let ts = Clock::get()?.unix_timestamp;
    if role == Role::Admin {
        // Proposals made by the outgoing admin do not survive it: the new
        // admin must re-propose any rotation it wants. Each cleared proposal
        // is reported as a cancellation.
        for other in [Role::PauseAuthority, Role::Treasury] {
            let previous_pending = config.pending_role_key(other);
            if previous_pending != Pubkey::default() {
                config.set_pending_role_key(other, Pubkey::default());
                emit!(RoleProposed {
                    role: other,
                    current: config.role_key(other),
                    previous_pending,
                    proposed: Pubkey::default(),
                    ts,
                });
            }
        }
    }
    emit!(RoleChanged {
        role,
        old,
        new: pending,
        ts,
    });
    Ok(())
}
