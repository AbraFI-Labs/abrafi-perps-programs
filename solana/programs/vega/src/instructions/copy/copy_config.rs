//! Protocol copy ceilings: `init_copy_config` creates them all off,
//! `set_copy_config` replaces them. Config authority only; every change emits
//! an event. Funding domain only, like mandate create and replace.
use crate::constants::VEGA_STATE_SEED;
use crate::{
    errors::{CopyError, VegaError},
    events::{CopyConfigInitialized, CopyConfigSet},
    instructions::copy::copy_mandate::{CopyMandateArgs, CopyMandateError, MAX_TOLERANCE_BPS},
    state::{
        copy::{
            CopyCeilings, CopyConfig, COPY_CEILING_OFF, COPY_CONFIG_RESERVED, COPY_CONFIG_SEED,
            COPY_CONFIG_VERSION, MAX_SLICE_LIFETIME_SLOTS,
        },
        VegaState,
    },
};
use anchor_lang::prelude::*;

/// True when `value` sits inside `ceiling`, or the ceiling is off.
fn within(value: u64, ceiling: u64) -> bool {
    ceiling == COPY_CEILING_OFF || value <= ceiling
}

/// Settings that cannot describe a usable limit are refused rather than
/// stored: a tolerance, BBO spread or slice band above 100%, a turnover
/// limit without its window (or the reverse), or a slice lifetime above
/// `MAX_SLICE_LIFETIME_SLOTS`.
pub(crate) fn validate_ceilings(c: &CopyCeilings) -> Result<()> {
    require!(
        c.max_entry_tolerance_bps <= MAX_TOLERANCE_BPS
            && c.max_exit_tolerance_bps <= MAX_TOLERANCE_BPS
            && c.max_bbo_spread_bps <= MAX_TOLERANCE_BPS
            && c.max_slice_band_bps <= MAX_TOLERANCE_BPS
            && c.slice_lifetime_slots <= MAX_SLICE_LIFETIME_SLOTS,
        CopyError::InvalidCeiling
    );
    require!(
        (c.turnover_limit == COPY_CEILING_OFF) == (c.turnover_window_secs == 0),
        CopyError::InvalidCeiling
    );
    Ok(())
}

/// True when mandate terms sit inside the ceilings that bound a term. The
/// position limit must fit both the per-market and the total exposure
/// ceiling. The order, signal-age, turnover and follower-count ceilings have
/// no mandate term and apply at fill time only.
fn within_ceilings(
    c: &CopyCeilings,
    entry_tolerance_bps: u16,
    exit_tolerance_bps: u16,
    max_position_notional: u64,
) -> bool {
    within(entry_tolerance_bps.into(), c.max_entry_tolerance_bps.into())
        && within(exit_tolerance_bps.into(), c.max_exit_tolerance_bps.into())
        && within(max_position_notional, c.max_market_exposure)
        && within(max_position_notional, c.max_total_exposure)
}

/// The same check as an error, for create and replace.
pub(crate) fn check_ceiling_terms(
    c: &CopyCeilings,
    entry_tolerance_bps: u16,
    exit_tolerance_bps: u16,
    max_position_notional: u64,
) -> Result<()> {
    require!(
        within_ceilings(
            c,
            entry_tolerance_bps,
            exit_tolerance_bps,
            max_position_notional
        ),
        CopyMandateError::AboveCeiling
    );
    Ok(())
}

/// Create and replace: the signed terms against the current ceilings.
pub(crate) fn check_args(config: &CopyConfig, args: &CopyMandateArgs) -> Result<()> {
    check_ceiling_terms(
        &config.ceilings,
        args.entry_tolerance_bps,
        args.exit_tolerance_bps,
        args.max_position_notional,
    )
}

/// Fill time: whether a stored mandate exceeds the ceilings now in force, so a
/// ceiling lowered after the mandate was written still binds it. A verdict,
/// not an error: the slice skips that follower's entry instead of failing.
pub(crate) fn exceeds_ceilings(
    config: &CopyConfig,
    mandate: &crate::state::copy::CopyMandate,
) -> bool {
    !within_ceilings(
        &config.ceilings,
        mandate.entry_tolerance_bps,
        mandate.exit_tolerance_bps,
        mandate.max_position_notional,
    )
}

#[derive(Accounts)]
pub struct InitCopyConfig<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        init,
        payer = payer,
        space = CopyConfig::LEN,
        seeds = [COPY_CONFIG_SEED, vega_state.key().as_ref()],
        bump,
    )]
    pub copy_config: Box<Account<'info, CopyConfig>>,
    #[account(constraint = authority.key() == vega_state.authority @ VegaError::Unauthorized)]
    pub authority: Signer<'info>,
    /// Funds rent, so the config authority (a multisig) only signs.
    #[account(mut)]
    pub payer: Signer<'info>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct SetCopyConfig<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        mut,
        seeds = [COPY_CONFIG_SEED, vega_state.key().as_ref()],
        bump = copy_config.bump,
    )]
    pub copy_config: Box<Account<'info, CopyConfig>>,
    #[account(constraint = authority.key() == vega_state.authority @ VegaError::Unauthorized)]
    pub authority: Signer<'info>,
}

/// One-time creation; `init` refuses a second call. Every ceiling starts off.
pub fn init_copy_config(ctx: Context<InitCopyConfig>) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let c = &mut ctx.accounts.copy_config;
    c.version = COPY_CONFIG_VERSION;
    c.vega_state = ctx.accounts.vega_state.key();
    c.bump = ctx.bumps.copy_config;
    c.ceilings = CopyCeilings::default();
    c.reserved = [0; COPY_CONFIG_RESERVED];
    emit!(CopyConfigInitialized {
        copy_config: c.key(),
        vega_state: c.vega_state,
        authority: ctx.accounts.authority.key(),
    });
    Ok(())
}

/// Replaces every ceiling at once; the event carries the old and new values.
pub fn set_copy_config(ctx: Context<SetCopyConfig>, ceilings: CopyCeilings) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    validate_ceilings(&ceilings)?;
    let c = &mut ctx.accounts.copy_config;
    let old = c.ceilings;
    c.ceilings = ceilings;
    emit!(CopyConfigSet {
        copy_config: c.key(),
        old,
        new: ceilings,
        authority: ctx.accounts.authority.key()
    });
    Ok(())
}
