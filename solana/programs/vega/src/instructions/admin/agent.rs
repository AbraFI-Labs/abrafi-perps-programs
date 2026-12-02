//! Agent-wallet authorization and revocation handlers. The `AgentAuth` account and its pure checks stay in `agent.rs`.
use crate::constants::{AGENT_AUTH_SEED, AGENT_NONCE_SEED, VEGA_STATE_SEED};
use crate::*;

pub fn handler_authorize_agent(
    ctx: Context<AuthorizeAgent>,
    agent: Pubkey,
    permissions: u32,
    expiry_ts: i64,
    nonce_floor: u64,
) -> Result<()> {
    let perms =
        crate::instructions::settlement::auth::agent::sanitize_requested_permissions(permissions)?;
    // A restricted wallet gets no new agent.
    crate::state::restriction::require_unrestricted(
        &ctx.accounts.restriction,
        &ctx.accounts.trader.key(),
    )?;
    let trader = ctx.accounts.trader.key();
    let now = Clock::get()?.unix_timestamp;
    // Every session ends: no expiry 0, none in the past, none beyond the
    // compiled maximum; and the agent is a real key other than the wallet.
    crate::instructions::settlement::auth::agent::validate_agent_session(
        &trader, &agent, expiry_ts, now,
    )?;
    // No protocol role key, held or proposed, may also sign a trader's
    // orders: a hot settler, ADL or liquidation key that could trade for a
    // wallet would merge two duties the role split keeps apart. A key that
    // becomes a role key after it was authorised is not caught here; the
    // operators pick fresh role keys.
    let vs = &ctx.accounts.vega_state;
    require!(
        !ctx.accounts.config.is_role_or_pending_key(
            &agent,
            &vs.authority,
            &vs.adl_authority,
        ),
        crate::errors::VegaError::AgentIsRoleKey
    );
    // The agent's nonce account is created here (the trader pays, so no one
    // else can create or grief it), so its orders settle without a separate
    // cancel call first. Its watermark only moves up, to `nonce_floor` when
    // that is higher, so re-authorising never revives a cancelled order; a
    // revoked key (watermark `u64::MAX`) is refused.
    let nonce = &mut ctx.accounts.agent_nonce;
    crate::instructions::settlement::auth::settle_order::initialize_nonce_state(
        nonce,
        trader,
        agent,
        ctx.bumps.agent_nonce,
    )?;
    let watermark = crate::instructions::settlement::auth::agent::authorised_watermark(
        nonce.cancel_watermark,
        nonce_floor,
    )?;
    if watermark != nonce.cancel_watermark {
        nonce.cancel_watermark = watermark;
        emit!(AgentOrdersCancelled {
            trader,
            agent,
            cancel_watermark: watermark,
            ts: now,
        });
    }
    let auth = &mut ctx.accounts.agent_auth;
    auth.trader = trader;
    auth.agent = agent;
    auth.permissions = perms;
    auth.expiry_ts = expiry_ts;
    auth.reserved = [0; 8];
    auth.active = true;
    auth.bump = ctx.bumps.agent_auth;
    Ok(())
}

/// Retires the agent key for good: its cancel watermark goes to `u64::MAX`,
/// so every order it signed is refused at once, and `authorize_agent` refuses
/// the key from then on (`AgentRetired`). Signed by the wallet only, with no
/// pause gate. A wallet restricted in the registry may still revoke: it only
/// takes risk away (a leaked agent key stops signing), so the registry
/// record is not read.
pub fn handler_revoke_agent(ctx: Context<RevokeAgent>) -> Result<()> {
    let trader = ctx.accounts.trader.key();
    let agent = ctx.accounts.agent_auth.agent;
    let nonce = &mut ctx.accounts.agent_nonce;
    crate::instructions::settlement::auth::settle_order::initialize_nonce_state(
        nonce,
        trader,
        agent,
        ctx.bumps.agent_nonce,
    )?;
    // `u64::MAX` is at or above any watermark, so this keeps it monotonic.
    nonce.cancel_watermark = u64::MAX;
    emit!(AgentOrdersCancelled {
        trader,
        agent,
        cancel_watermark: u64::MAX,
        ts: Clock::get()?.unix_timestamp,
    });
    // Defensive: mark inactive before close so any in-flight read fails.
    ctx.accounts.agent_auth.active = false;
    Ok(())
}

#[derive(Accounts)]
#[instruction(agent: Pubkey)]
pub struct AuthorizeAgent<'info> {
    #[account(
        init_if_needed,
        payer = trader,
        space = AgentAuth::LEN,
        seeds = [AGENT_AUTH_SEED, trader.key().as_ref(), agent.as_ref()],
        bump,
    )]
    pub agent_auth: Account<'info, AgentAuth>,
    /// The agent's nonce account (its cancel watermark), created here if
    /// needed and paid by the trader.
    #[account(
        init_if_needed,
        payer = trader,
        space = crate::instructions::settlement::auth::settle_order::AgentNonce::LEN,
        seeds = [AGENT_NONCE_SEED, trader.key().as_ref(), agent.as_ref()],
        bump,
    )]
    pub agent_nonce:
        Account<'info, crate::instructions::settlement::auth::settle_order::AgentNonce>,
    /// The REAL wallet owner. Authorizing an agent is the one action that always
    /// requires the trader's own signature.
    #[account(mut)]
    pub trader: Signer<'info>,
    /// CHECK: the wallet's Vega compliance record address, derived and
    /// read by `require_unrestricted`; an address with no account is
    /// unrestricted.
    pub restriction: UncheckedAccount<'info>,
    /// The root: its config authority and ADL key, which the agent
    /// may not be.
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, crate::state::VegaState>>,
    /// The other role keys and every pending role proposal, which the agent
    /// may not be either.
    #[account(
        seeds = [crate::state::config::PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, crate::state::ProtocolConfig>>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct RevokeAgent<'info> {
    #[account(
        mut,
        close = trader,
        seeds = [AGENT_AUTH_SEED, trader.key().as_ref(), agent_auth.agent.as_ref()],
        bump = agent_auth.bump,
        has_one = trader,
    )]
    pub agent_auth: Account<'info, AgentAuth>,
    /// The agent's nonce account; its watermark goes to `u64::MAX`. Created if
    /// it does not exist yet (the trader pays), so a revoke always retires
    /// the key.
    #[account(
        init_if_needed,
        payer = trader,
        space = crate::instructions::settlement::auth::settle_order::AgentNonce::LEN,
        seeds = [AGENT_NONCE_SEED, trader.key().as_ref(), agent_auth.agent.as_ref()],
        bump,
    )]
    pub agent_nonce:
        Account<'info, crate::instructions::settlement::auth::settle_order::AgentNonce>,
    /// The real trader (must match AgentAuth.trader). Only the owner can revoke.
    #[account(mut)]
    pub trader: Signer<'info>,
    pub system_program: Program<'info, System>,
    /// CHECK: not read: a restricted wallet may revoke. Kept so the account
    /// list stays as integrators build it (the wallet's registry record
    /// address by convention).
    pub restriction: UncheckedAccount<'info>,
}
