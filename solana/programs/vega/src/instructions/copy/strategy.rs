//! Leader strategies: a leader's own wallet publishes one trader account as a
//! strategy that followers may copy or fade, pauses and resumes it, and winds
//! it down for good. The config authority can only hold or release a strategy
//! (moderation); it cannot publish, wind down, change terms or move funds.
//!
//! The leader's state and the authority's hold are separate fields, so a
//! leader resume never lifts a hold and a released hold never restarts a
//! strategy the leader paused or wound down. None of these instructions moves
//! funds, so they take no pause flag. A wind-down does not need the leader to
//! be flat: a planned departure stops new subscriptions first.
//!
//! Every action runs on the funding domain, the only one a root can have.
//! Pausing, resuming, winding down and the hold stay available, like
//! `revoke_copy_mandate`, so a leader and the config authority can always
//! stop or restrict a strategy.
use crate::constants::{TRADER_SEED, VEGA_STATE_SEED};
use crate::errors::{StrategyError, VegaError};
use crate::events::{StrategyAuthorityPauseSet, StrategyPublished, StrategyStateChanged};
use crate::state::config::{ProtocolConfig, PROTOCOL_CONFIG_SEED};
use crate::state::copy::{
    Strategy, StrategyState, STRATEGY_FIRST_ELIGIBILITY_VERSION, STRATEGY_RESERVED, STRATEGY_SEED,
    STRATEGY_VERSION,
};
use crate::state::{TraderAccount, VegaState};
use anchor_lang::prelude::*;

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct PublishStrategyArgs {
    /// The leader's trader account index the strategy is bound to.
    pub account_index: u16,
    /// Copy/Fade eligibility; at least one. It cannot change after
    /// publishing and the account is never published again, so a strategy
    /// allowing neither would bar this trader account from leading for good.
    pub copy_allowed: bool,
    pub fade_allowed: bool,
}

/// A change the leader asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LeaderAction {
    Pause,
    Resume,
    Unpublish,
}

/// The leader's lifecycle. Pausing and resuming must change the state, and
/// nothing leaves `WindingDown`.
pub(crate) fn leader_transition(
    from: StrategyState,
    action: LeaderAction,
) -> Result<StrategyState> {
    match (from, action) {
        (StrategyState::Live, LeaderAction::Pause) => Ok(StrategyState::Paused),
        (StrategyState::Paused, LeaderAction::Resume) => Ok(StrategyState::Live),
        (StrategyState::Live | StrategyState::Paused, LeaderAction::Unpublish) => {
            Ok(StrategyState::WindingDown)
        }
        _ => err!(StrategyError::InvalidTransition),
    }
}

/// Protocol role keys stay out of copy trading, so a key that settles or
/// governs the protocol never also leads followers' positions. A role left
/// unset is the default key, which no signer can be.
pub(crate) fn check_leader_role(
    leader: &Pubkey,
    root: &VegaState,
    config: &ProtocolConfig,
) -> Result<()> {
    require!(
        *leader != root.authority
            && *leader != config.settler
            && *leader != root.adl_authority
            && *leader != config.pause_authority
            && *leader != config.liquidation_authority
            && *leader != config.compliance_attester,
        StrategyError::RoleKey
    );
    Ok(())
}

/// Refuses a trader account whose `copy_mandate` binding is set
/// (`FollowerCannotLead`).
pub(crate) fn require_not_follower(copy_mandate: &Pubkey) -> Result<()> {
    require!(
        *copy_mandate == Pubkey::default(),
        StrategyError::FollowerCannotLead
    );
    Ok(())
}

#[derive(Accounts)]
#[instruction(args: PublishStrategyArgs)]
pub struct PublishStrategy<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    /// Read for the settler key and the trader-account cap.
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    /// Derived from the signer, so a wallet can publish only its own account.
    #[account(
        seeds = [TRADER_SEED, leader.key().as_ref(), &args.account_index.to_le_bytes()],
        bump = trader_account.bump,
        constraint = trader_account.owner == leader.key() @ StrategyError::Binding,
        constraint = trader_account.vega_state == vega_state.key() @ StrategyError::Binding,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    /// One strategy per trader account. `init` refuses a second publish in any
    /// state, so a wound-down strategy can never be published again.
    #[account(
        init,
        payer = leader,
        space = Strategy::LEN,
        seeds = [STRATEGY_SEED, trader_account.key().as_ref()],
        bump,
    )]
    pub strategy: Box<Account<'info, Strategy>>,
    #[account(mut)]
    pub leader: Signer<'info>,
    pub system_program: Program<'info, System>,
    /// CHECK: the leader wallet's Vega compliance record address,
    /// derived and read by `require_unrestricted`.
    pub restriction: UncheckedAccount<'info>,
}

#[derive(Accounts)]
pub struct SetStrategyPaused<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
        seeds = [STRATEGY_SEED, strategy.leader_trader_account.as_ref()],
        bump = strategy.bump,
        has_one = leader @ StrategyError::Binding,
        has_one = vega_state @ StrategyError::Binding,
    )]
    pub strategy: Box<Account<'info, Strategy>>,
    pub leader: Signer<'info>,
    /// CHECK: derived and read by `require_unrestricted` on a resume only.
    /// The leader wallet's Vega compliance record address, read on a resume
    /// only: a restricted leader may pause, which stops new copies, but not
    /// invite followers again.
    pub restriction: UncheckedAccount<'info>,
}

#[derive(Accounts)]
pub struct UnpublishStrategy<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
        seeds = [STRATEGY_SEED, strategy.leader_trader_account.as_ref()],
        bump = strategy.bump,
        has_one = leader @ StrategyError::Binding,
        has_one = vega_state @ StrategyError::Binding,
    )]
    pub strategy: Box<Account<'info, Strategy>>,
    pub leader: Signer<'info>,
    /// CHECK: not read; the wallet's registry record address by convention.
    /// Not read: a restricted leader may wind its strategy down, which only
    /// stops new copies; the account stays so the list is as integrators
    /// build it.
    pub restriction: UncheckedAccount<'info>,
}

#[derive(Accounts)]
pub struct SetStrategyAuthorityPause<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
        seeds = [STRATEGY_SEED, strategy.leader_trader_account.as_ref()],
        bump = strategy.bump,
        has_one = vega_state @ StrategyError::Binding,
    )]
    pub strategy: Box<Account<'info, Strategy>>,
    #[account(constraint = authority.key() == vega_state.authority @ VegaError::Unauthorized)]
    pub authority: Signer<'info>,
}

/// Leader-signed and leader-paid. The trader account must already exist, its
/// index must be below the config's `trader_account_cap_peak`, and it must not
/// be bound to a copy mandate.
pub fn publish_strategy(ctx: Context<PublishStrategy>, args: PublishStrategyArgs) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    require!(
        args.copy_allowed || args.fade_allowed,
        StrategyError::NoMode
    );
    check_leader_role(&a.leader.key(), &a.vega_state, &a.config)?;
    // An existing account keeps working after the cap is lowered, so the
    // bound is the peak; the account already exists, so this cannot fail on a
    // consistent root.
    require!(
        args.account_index < a.config.trader_account_cap_peak,
        crate::errors::SettlementError::TraderAccountIndexAboveCap
    );
    // A follower account trades only for the mandate it is bound to, even
    // after a revoke; the owner releases it before it can lead.
    require_not_follower(&a.trader_account.copy_mandate)?;
    // A restricted wallet opens nothing new, and a strategy invites followers.
    crate::state::restriction::require_unrestricted(&a.restriction, &a.leader.key())?;
    let clock = Clock::get()?;
    let slot = clock.slot;
    a.strategy.set_inner(Strategy {
        version: STRATEGY_VERSION,
        vega_state: a.vega_state.key(),
        leader: a.leader.key(),
        account_index: args.account_index,
        leader_trader_account: a.trader_account.key(),
        bump: ctx.bumps.strategy,
        state: StrategyState::Live,
        authority_paused: false,
        copy_allowed: args.copy_allowed,
        fade_allowed: args.fade_allowed,
        eligibility_version: STRATEGY_FIRST_ELIGIBILITY_VERSION,
        published_slot: slot,
        updated_slot: slot,
        reserved: [0; STRATEGY_RESERVED],
        runs: Default::default(),
    });
    let s = &a.strategy;
    emit!(StrategyPublished {
        strategy: s.key(),
        leader: s.leader,
        account_index: s.account_index,
        leader_trader_account: s.leader_trader_account,
        copy_allowed: s.copy_allowed,
        fade_allowed: s.fade_allowed,
        eligibility_version: s.eligibility_version,
        slot,
        unix_timestamp: clock.unix_timestamp,
    });
    Ok(())
}

/// Leader-signed pause (`true`) or resume (`false`). A resume while the config
/// authority holds the strategy leaves it held. A restricted leader may pause
/// (it reduces risk) but not resume (that invites followers again).
pub fn set_strategy_paused(ctx: Context<SetStrategyPaused>, paused: bool) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    if !paused {
        crate::state::restriction::require_unrestricted(
            &ctx.accounts.restriction,
            &ctx.accounts.leader.key(),
        )?;
    }
    let action = if paused {
        LeaderAction::Pause
    } else {
        LeaderAction::Resume
    };
    let s = &mut ctx.accounts.strategy;
    apply_leader_action(s, action)
}

/// Leader-signed, final wind-down; a restricted leader may send it.
pub fn unpublish_strategy(ctx: Context<UnpublishStrategy>) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let s = &mut ctx.accounts.strategy;
    apply_leader_action(s, LeaderAction::Unpublish)
}

/// Applies a leader change through `leader_transition` and emits it.
fn apply_leader_action(s: &mut Account<Strategy>, action: LeaderAction) -> Result<()> {
    let old = s.state;
    let new = leader_transition(old, action)?;
    let slot = Clock::get()?.slot;
    s.state = new;
    s.updated_slot = slot;
    emit!(StrategyStateChanged {
        strategy: s.key(),
        leader: s.leader,
        old,
        new,
        slot,
    });
    Ok(())
}

/// Config-authority hold or release, in any state. Setting the current value
/// is accepted and still emits, as `set_copy_paused` does.
pub fn set_strategy_authority_pause(
    ctx: Context<SetStrategyAuthorityPause>,
    paused: bool,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let slot = Clock::get()?.slot;
    let s = &mut ctx.accounts.strategy;
    let old = s.authority_paused;
    s.authority_paused = paused;
    s.updated_slot = slot;
    emit!(StrategyAuthorityPauseSet {
        strategy: s.key(),
        leader: s.leader,
        old,
        new: paused,
        authority: ctx.accounts.authority.key(),
        slot,
    });
    Ok(())
}

#[cfg(test)]
mod tests;
