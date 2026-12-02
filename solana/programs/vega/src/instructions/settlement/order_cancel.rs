//! Signed-order cancel-watermark handler.
use crate::constants::{AGENT_AUTH_SEED, AGENT_NONCE_SEED};
use crate::*;

/// Cancels every signed order of this trader/agent pair whose nonce is at or
/// below `cancel_watermark`: the watermark is inclusive despite the
/// instruction's name. A fill then needs `nonce > cancel_watermark`
/// (`NonceBelowWatermark` otherwise), and the watermark only moves up
/// (`NonMonotonicWatermark`). A wallet restricted in the registry may still
/// cancel: cancelling only takes risk away, so the record is not read.
pub fn handler_cancel_agent_orders_through(
    ctx: Context<CancelAgentOrders>,
    cancel_watermark: u64,
) -> Result<()> {
    let auth = &ctx.accounts.agent_auth;
    require!(auth.active, VegaError::AgentRevoked);
    let signer = ctx.accounts.authority_signer.key();
    require!(
        signer == auth.trader || signer == auth.agent,
        VegaError::Unauthorized
    );
    let nonce = &mut ctx.accounts.agent_nonce;
    instructions::settlement::auth::settle_order::initialize_nonce_state(
        nonce,
        auth.trader,
        auth.agent,
        ctx.bumps.agent_nonce,
    )?;
    instructions::settlement::auth::settle_order::advance_cancel_watermark(
        nonce,
        cancel_watermark,
    )?;
    emit!(AgentOrdersCancelled {
        trader: auth.trader,
        agent: auth.agent,
        cancel_watermark,
        ts: Clock::get()?.unix_timestamp,
    });
    Ok(())
}

#[derive(Accounts)]
pub struct CancelAgentOrders<'info> {
    #[account(
        seeds = [AGENT_AUTH_SEED, agent_auth.trader.as_ref(), agent_auth.agent.as_ref()],
        bump = agent_auth.bump,
    )]
    pub agent_auth: Account<'info, AgentAuth>,
    #[account(
        init_if_needed,
        payer = authority_signer,
        space = instructions::settlement::auth::settle_order::AgentNonce::LEN,
        seeds = [AGENT_NONCE_SEED, agent_auth.trader.as_ref(), agent_auth.agent.as_ref()],
        bump,
    )]
    pub agent_nonce: Account<'info, instructions::settlement::auth::settle_order::AgentNonce>,
    #[account(mut)]
    pub authority_signer: Signer<'info>,
    pub system_program: Program<'info, System>,
    /// CHECK: not read: a restricted wallet may cancel. Kept so the account
    /// list stays as integrators build it (the trader wallet's registry
    /// record address by convention).
    pub restriction: UncheckedAccount<'info>,
}
