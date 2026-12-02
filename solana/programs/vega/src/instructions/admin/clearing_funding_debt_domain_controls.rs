//! Root controls of the pooled domain: the root pause, the two-step
//! config-authority rotation (`set_config_authority` proposes,
//! `accept_config_authority` accepts). None moves money or writes a price.
//! `ActivationDisabled` (7900) and `CensusRequired` (7901) stay reserved:
//! error codes are append-only. The ADL key rotates
//! through `propose_role` / `accept_role` (`Role::Adl`).
use crate::constants::VEGA_STATE_SEED;
use anchor_lang::prelude::*;
#[path = "clearing_funding_debt_domain_envelope.rs"]
mod clearing_funding_debt_domain_envelope;
use self::clearing_funding_debt_domain_envelope as envelope;
use crate::{
    errors::{SettlementError, VegaError},
    events::{ConfigAuthorityProposed, ConfigAuthorityRotated, ProtocolPauseSet},
    instructions::admin::clearing_funding_state::FundingAdmissionError,
    state::{
        config::{ProtocolConfig, ProtocolPauseScope, PROTOCOL_CONFIG_SEED},
        VegaState,
    },
};

pub(crate) use envelope::roles as g_roles;

#[error_code(offset = 7900)]
pub enum DebtDomainControlError {
    #[msg("Debt domain activation is disabled until the complete M2 stack is qualified")]
    ActivationDisabled,
    /// No longer returned: only domain-2 roots exist, and the root guard
    /// refuses any other domain first. Kept so the code is never reused.
    #[msg("Retired: domain3 authority rotation requires a complete root-wide census and migration receipt")]
    CensusRequired,
}

#[derive(Accounts)]
pub struct FundingRootControl<'info> {
    #[account(
        mut,
        seeds = [VEGA_STATE_SEED],
        bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    pub authority: Signer<'info>,
}

pub fn set_funding_root_paused(ctx: Context<FundingRootControl>, paused: bool) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    g_roles(&ctx.accounts.to_account_infos(), Some(0))?;
    require!(
        ctx.remaining_accounts.is_empty(),
        FundingAdmissionError::Binding
    );
    let a = ctx.accounts;
    require!(
        !a.vega_state.to_account_info().executable
            && !a.vega_state.to_account_info().is_signer
            && a.vega_state.bump == ctx.bumps.vega_state,
        FundingAdmissionError::Binding
    );
    require_keys_eq!(
        a.authority.key(),
        a.vega_state.authority,
        VegaError::Unauthorized
    );
    // Deliberately no supported_root: pausing and unpausing must remain available.
    let old = a.vega_state.paused;
    a.vega_state.paused = paused;
    emit!(ProtocolPauseSet {
        scope: ProtocolPauseScope::Soft,
        old,
        new: paused,
        by: a.authority.key(),
        by_pause_key: false,
        slot: Clock::get()?.slot,
    });
    Ok(())
}

/// First step of the config-authority rotation, signed by the current config
/// authority. A new proposal overwrites the previous one and
/// `Pubkey::default()` cancels it; the key changes only when the proposed key
/// signs `accept_config_authority`.
#[derive(Accounts)]
pub struct ProposeConfigAuthority<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    pub authority: Signer<'info>,
}

pub fn set_config_authority(
    ctx: Context<ProposeConfigAuthority>,
    new_authority: Pubkey,
    expected_old_authority: Pubkey,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    g_roles(&ctx.accounts.to_account_infos(), Some(1))?;
    require!(
        ctx.remaining_accounts.is_empty(),
        FundingAdmissionError::Binding
    );
    let a = ctx.accounts;
    require!(
        !a.vega_state.to_account_info().executable
            && !a.vega_state.to_account_info().is_signer
            && a.vega_state.bump == ctx.bumps.vega_state,
        FundingAdmissionError::Binding
    );
    require_keys_eq!(
        a.authority.key(),
        a.vega_state.authority,
        VegaError::Unauthorized
    );
    require_keys_eq!(
        expected_old_authority,
        a.vega_state.authority,
        VegaError::Unauthorized
    );
    require!(
        new_authority != a.vega_state.authority,
        SettlementError::AuthorityUnchanged
    );
    // The default key cancels a proposal, so it is exempt.
    if new_authority != Pubkey::default() {
        require_distinct_roles(new_authority, &a.vega_state, &a.config)?;
    }
    a.config.pending_authority = new_authority;
    emit!(ConfigAuthorityProposed {
        proposed: new_authority,
        proposer: a.authority.key()
    });
    Ok(())
}

/// The config authority must stay a separate key from the settlement and ADL
/// hot keys, so that compromising either cannot also take the root; from the
/// pause key, current or
/// proposed, so that the key that may pause without a time lock is never also
/// the one that unpauses; from the liquidation key, current or proposed, so that the key that starts
/// liquidations never also governs; and from the compliance attester, current
/// or proposed, so that the key approving deposits and withdrawals never also
/// governs. The pending ADL key is refused too, so it can never become both.
fn require_distinct_roles(key: Pubkey, root: &VegaState, config: &ProtocolConfig) -> Result<()> {
    require!(
        key != config.settler
            && key != root.adl_authority
            && key != config.pending_adl
            && key != config.pause_authority
            && key != config.pending_pause
            && key != config.liquidation_authority
            && key != config.pending_liquidation
            && key != config.compliance_attester
            && key != config.pending_compliance_attester,
        SettlementError::AuthorityRoleConflict
    );
    Ok(())
}

/// Second step of the config-authority rotation, signed by the proposed key.
#[derive(Accounts)]
pub struct AcceptConfigAuthority<'info> {
    #[account(
        mut,
        seeds = [VEGA_STATE_SEED],
        bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    pub new_authority: Signer<'info>,
}

/// Requiring the proposed key's own signature proves the operator controls it
/// before the old authority stops working. The proposal needs no proposer
/// check: the config authority changes only here, and this clears it.
pub fn accept_config_authority(ctx: Context<AcceptConfigAuthority>) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    g_roles(&ctx.accounts.to_account_infos(), Some(0))?;
    require!(
        ctx.remaining_accounts.is_empty(),
        FundingAdmissionError::Binding
    );
    let a = ctx.accounts;
    require!(
        !a.vega_state.to_account_info().executable
            && !a.vega_state.to_account_info().is_signer
            && a.vega_state.bump == ctx.bumps.vega_state,
        FundingAdmissionError::Binding
    );
    let pending = a.config.pending_authority;
    require!(pending != Pubkey::default(), SettlementError::NoPendingRole);
    require_keys_eq!(
        a.new_authority.key(),
        pending,
        SettlementError::UnauthorizedRole
    );
    // Re-checked here: the settler or ADL key may have changed since the proposal.
    require_distinct_roles(pending, &a.vega_state, &a.config)?;
    let old = a.vega_state.authority;
    a.vega_state.authority = pending;
    a.config.pending_authority = Pubkey::default();
    a.config.clear_role_proposals();
    emit!(ConfigAuthorityRotated { old, new: pending });
    Ok(())
}
