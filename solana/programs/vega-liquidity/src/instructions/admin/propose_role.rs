use anchor_lang::prelude::*;

use crate::constants::CONFIG_SEED;
use crate::errors::LiquidityError;
use crate::events::RoleProposed;
use crate::state::{LiquidityConfig, Role};

#[derive(Accounts)]
pub struct ProposeRole<'info> {
    #[account(
        mut,
        seeds = [CONFIG_SEED],
        bump = config.bump,
    )]
    pub config: Account<'info, LiquidityConfig>,

    /// Every role key is proposed by the admin (the config Squad).
    #[account(address = config.admin @ LiquidityError::Unauthorized)]
    pub admin: Signer<'info>,
}

/// Step 1 of a two-step rotation. `Pubkey::default()` cancels a proposal.
pub fn propose_role_handler(ctx: Context<ProposeRole>, role: Role, new_key: Pubkey) -> Result<()> {
    let config = &mut ctx.accounts.config;
    if new_key != Pubkey::default() {
        require!(
            new_key != config.role_key(role),
            LiquidityError::InvalidAuthority
        );
        config.require_role_key_allowed(role, new_key)?;
    }
    let previous_pending = config.pending_role_key(role);
    config.set_pending_role_key(role, new_key);
    emit!(RoleProposed {
        role,
        current: config.role_key(role),
        previous_pending,
        proposed: new_key,
        ts: Clock::get()?.unix_timestamp,
    });
    Ok(())
}
