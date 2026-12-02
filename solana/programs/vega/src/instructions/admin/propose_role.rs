//! `propose_role`: first step of a two-step role-key rotation.
use crate::constants::VEGA_STATE_SEED;
use crate::{
    errors::{SettlementError, VegaError},
    events::RoleProposed,
    state::{config::*, VegaState},
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
pub struct ProposeRole<'info> {
    #[account(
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
    #[account(constraint = authority.key() == vega_state.authority @ VegaError::Unauthorized)]
    pub authority: Signer<'info>,
}

/// The config authority is a timelocked multisig, which supplies the delay, so
/// the program adds none. A new proposal overwrites the previous one, and
/// `Pubkey::default()` cancels it.
pub fn propose_role(ctx: Context<ProposeRole>, role: Role, new_key: Pubkey) -> Result<()> {
    let root = &ctx.accounts.vega_state;
    let config = &ctx.accounts.config;
    // Every role key stays separate from the others: the settler from the
    // config authority, so that compromising the hot settler key cannot also
    // take the root, and from the ADL key, so that the two hot keys never
    // merge; the pause key from all, so that the one key with no time lock
    // can only stop the protocol and never also move money or govern; the
    // liquidation key from all, so that the key that starts liquidations
    // never also settles, governs, pauses or moves money; the compliance
    // attester from all, so that the key approving deposits and withdrawals
    // can never also act on them.
    // The default key cancels a proposal, so it is exempt; an unset role is
    // the default key, so it never matches a real proposal.
    require!(
        new_key == Pubkey::default()
            || config.role_key_is_distinct(
                role,
                &new_key,
                &root.authority,
                &root.adl_authority,
            ),
        SettlementError::AuthorityRoleConflict
    );
    // Record who proposed, so a later authority rotation invalidates the proposal.
    let proposer = if new_key == Pubkey::default() {
        Pubkey::default()
    } else {
        root.authority
    };
    ctx.accounts
        .config
        .set_pending_role(role, new_key, proposer);
    emit!(RoleProposed {
        role,
        proposed: new_key,
        proposer: ctx.accounts.authority.key()
    });
    Ok(())
}
