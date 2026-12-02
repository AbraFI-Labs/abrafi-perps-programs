//! Protocol initialization (`initialize_vega`): creates the root
//! (`VegaState`) and its settlement-role config (`ProtocolConfig`) in one
//! instruction, co-signed by Vega's upgrade authority, with the settler, the
//! fee wallet and the launch trader-account cap.
use crate::constants::VEGA_STATE_SEED;
use crate::instructions::settlement::fee_wallet::require_valid_fee_wallet;
use crate::state::config::{
    ProtocolConfig, COLLATERAL_RECOGNITION_OFF, INITIAL_MAINTENANCE_RAISE_STEP_BPS,
    INITIAL_MAINTENANCE_RAISE_WINDOW_SECS, INITIAL_MIN_RESTRICTED_SECS,
    INITIAL_TRADER_ACCOUNT_CAP, PROTOCOL_CONFIG_SEED, PROTOCOL_CONFIG_VERSION,
};
use crate::*;
use anchor_lang::solana_program::bpf_loader_upgradeable;

pub fn handler_initialize_vega(
    ctx: Context<InitializeVega>,
    settlement_mint: Pubkey,
    max_total_oi: u64,
    settler: Pubkey,
) -> Result<()> {
    // An unset settler would leave a config no fill can satisfy. The settler
    // is a hot key: if it were also the config authority, a compromised
    // settler would take the root (the ADL and other keys start unset, so
    // the authority is the only key to compare).
    require!(settler != Pubkey::default(), crate::errors::VegaError::InvalidAuthority);
    require!(
        settler != ctx.accounts.authority.key(),
        crate::errors::SettlementError::AuthorityRoleConflict
    );
    require_valid_fee_wallet(
        &ctx.accounts.fee_wallet.to_account_info(),
        &settlement_mint,
        &ctx.accounts.vega_state.key(),
        &ctx.accounts.config.key(),
    )?;
    let fee_wallet = ctx.accounts.fee_wallet.key();
    let state = &mut ctx.accounts.vega_state;
    state.authority = ctx.accounts.authority.key();
    state.settlement_mint = settlement_mint;
    state.max_total_oi = max_total_oi;
    state.current_total_oi = 0;
    state.total_fees_collected = 0;
    state.global_pause = false;
    state.bump = ctx.bumps.vega_state;
    // Caps 0 = unlimited and the soft pause off until the config authority
    // sets them.
    state.global_oi_cap = 0;
    state.per_user_notional_cap = 0;
    state.paused = false;
    // The ADL key starts unset, with no fallback to the config authority:
    // its paths stay refused until a key is proposed and accepts
    // (`propose_role` / `accept_role`).
    state.adl_authority = Pubkey::default();
    state.global_unpaused_ts = 0;
    // `init` allocated EXTENDED_ROOT_LEN and Anchor serialises only the Borsh
    // prefix, so this is the sole write of the domain byte. `init` also refuses
    // an existing root, so the byte can never be rewritten here.
    let info = ctx.accounts.vega_state.to_account_info();
    let mut data = info.try_borrow_mut_data()?;
    require!(
        data.len() == accounting_version::EXTENDED_ROOT_LEN,
        accounting_version::AccountingVersionError::InvalidState
    );
    data[accounting_version::DOMAIN_TAIL_OFFSET] = FUNDING_DOMAIN;
    drop(data);
    init_config(&mut ctx.accounts.config, settler, fee_wallet, ctx.bumps.config);
    emit!(crate::events::ProtocolConfigInitialized {
        config: ctx.accounts.config.key(),
        settler,
        authority: ctx.accounts.authority.key(),
        trader_account_cap: INITIAL_TRADER_ACCOUNT_CAP,
        fee_wallet,
    });
    Ok(())
}

/// The config's launch values: the settler, the launch trader-account cap
/// (also its peak), every other role key unset (each stays refused until
/// the config authority proposes it and it accepts), collateral margin and
/// recognition off, the fee wallet, and no live maintenance-margin raise.
fn init_config(config: &mut ProtocolConfig, settler: Pubkey, fee_wallet: Pubkey, bump: u8) {
    config.version = PROTOCOL_CONFIG_VERSION;
    config.settler = settler;
    config.pending_settler = Pubkey::default();
    config.proposer = Pubkey::default();
    config.bump = bump;
    config.collateral_margin = false;
    config.copy_paused = false;
    config.pending_authority = Pubkey::default();
    config.collateral_recognition = COLLATERAL_RECOGNITION_OFF;
    config.reassess_health_bps = 0;
    config.sale_for_uncovered_loss = true;
    config.trader_account_cap = INITIAL_TRADER_ACCOUNT_CAP;
    config.trader_account_cap_peak = INITIAL_TRADER_ACCOUNT_CAP;
    config.pause_authority = Pubkey::default();
    config.pending_pause = Pubkey::default();
    config.pause_proposer = Pubkey::default();
    config.pending_adl = Pubkey::default();
    config.adl_proposer = Pubkey::default();
    config.fee_wallet = fee_wallet;
    config.maintenance_raise_step_bps = INITIAL_MAINTENANCE_RAISE_STEP_BPS;
    config.maintenance_raise_window_secs = INITIAL_MAINTENANCE_RAISE_WINDOW_SECS;
    config.min_restricted_secs = INITIAL_MIN_RESTRICTED_SECS;
    config.unthresholded_assets = 0;
    config.loan_health_pools = 0;
    config.liquidation_authority = Pubkey::default();
    config.pending_liquidation = Pubkey::default();
    config.liquidation_proposer = Pubkey::default();
    config.risk_epoch = 0;
    config.compliance_attester = Pubkey::default();
    config.pending_compliance_attester = Pubkey::default();
    config.compliance_attester_proposer = Pubkey::default();
}

/// The pooled funding accounting domain, the only one a new root may use.
pub const FUNDING_DOMAIN: u8 = 2;

#[derive(Accounts)]
pub struct InitializeVega<'info> {
    #[account(
        init,
        payer = authority,
        space = accounting_version::EXTENDED_ROOT_LEN,
        seeds = [VEGA_STATE_SEED],
        bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        init,
        payer = authority,
        space = ProtocolConfig::LEN,
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
    /// CHECK: the fee wallet, stored in the config; `require_valid_fee_wallet`
    /// requires an initialised, unfrozen classic SPL Token account of the
    /// settlement mint, not owned by a Vega or vega-liquidity authority, nor a
    /// protocol vault.
    pub fee_wallet: UncheckedAccount<'info>,
    #[account(mut)]
    pub authority: Signer<'info>,
    pub system_program: Program<'info, System>,
    /// Must be Vega's upgrade authority, so nobody but the deployer can create
    /// the single root and take its config authority. It may be the same key
    /// as `authority`.
    pub upgrade_authority: Signer<'info>,
    /// Vega's ProgramData: the derivation pins it to `crate::ID` and `Account`
    /// checks it is owned by the upgradeable loader. An immutable program (no
    /// upgrade authority) cannot be initialised.
    #[account(
        seeds = [crate::ID.as_ref()],
        bump,
        seeds::program = bpf_loader_upgradeable::ID,
        constraint = program_data.upgrade_authority_address == Some(upgrade_authority.key())
            @ crate::errors::SettlementError::NotUpgradeAuthority,
    )]
    pub program_data: Account<'info, ProgramData>,
}
