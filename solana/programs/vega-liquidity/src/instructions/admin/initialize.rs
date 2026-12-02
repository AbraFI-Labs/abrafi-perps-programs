use anchor_lang::prelude::*;
use anchor_lang::solana_program::bpf_loader_upgradeable;

use crate::caller::{vega_caller_address, vega_vault_authority_address};
use crate::constants::*;
use crate::errors::LiquidityError;
use crate::events::Initialized;
use crate::state::{DebtParams, LineParams, LiquidityConfig};
use crate::token::{load_mint, load_token_account, require_token_program};

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug)]
pub struct InitializeArgs {
    pub admin: Pubkey,
    pub pause_authority: Pubkey,
    pub treasury: Pubkey,
}

#[derive(Accounts)]
pub struct Initialize<'info> {
    #[account(mut)]
    pub payer: Signer<'info>,

    /// Must be the program's upgrade authority, so nobody can front-run the
    /// deployment and initialise the config with their own keys.
    pub upgrade_authority: Signer<'info>,

    /// This program's ProgramData: the derivation pins it to `crate::ID`, and
    /// `Account` checks it is owned by the upgradeable loader.
    #[account(
        seeds = [crate::ID.as_ref()],
        bump,
        seeds::program = bpf_loader_upgradeable::ID,
        constraint = program_data.upgrade_authority_address == Some(upgrade_authority.key())
            @ LiquidityError::NotUpgradeAuthority,
    )]
    pub program_data: Account<'info, ProgramData>,

    #[account(
        init,
        payer = payer,
        space = LiquidityConfig::LEN,
        seeds = [CONFIG_SEED],
        bump,
    )]
    pub config: Account<'info, LiquidityConfig>,

    /// CHECK: owner, layout, decimals and extensions checked by `token::load_mint`.
    pub settlement_mint: UncheckedAccount<'info>,

    /// CHECK: must be SPL Token or Token-2022 and the owner of `settlement_mint`.
    pub settlement_token_program: UncheckedAccount<'info>,

    /// CHECK: checked by `token::load_token_account` (owner, mint, state,
    /// extensions) and its owner field must be Vega's vault authority PDA.
    pub vega_settlement_vault: UncheckedAccount<'info>,

    pub system_program: Program<'info, System>,
}

pub fn initialize_handler(ctx: Context<Initialize>, args: InitializeArgs) -> Result<()> {
    // PROPOSED role separation: three non-default, distinct keys.
    let keys = [args.admin, args.pause_authority, args.treasury];
    require!(
        keys.iter().all(|k| *k != Pubkey::default()),
        LiquidityError::InvalidAuthority
    );
    require!(
        keys[0] != keys[1] && keys[0] != keys[2] && keys[1] != keys[2],
        LiquidityError::InvalidAuthority
    );

    let token_program = ctx.accounts.settlement_token_program.key();
    require_token_program(&token_program)?;

    let mint = ctx.accounts.settlement_mint.key();
    let mint_info = load_mint(
        &ctx.accounts.settlement_mint.to_account_info(),
        &token_program,
    )?;
    require!(
        mint_info.decimals == SETTLEMENT_DECIMALS,
        LiquidityError::InvalidMint
    );

    let vega_vault_authority = vega_vault_authority_address();
    let vault = load_token_account(
        &ctx.accounts.vega_settlement_vault.to_account_info(),
        &token_program,
        &mint,
    )
    .map_err(|_| error!(LiquidityError::InvalidVegaVault))?;
    require!(
        vault.owner == vega_vault_authority,
        LiquidityError::InvalidVegaVault
    );

    let vega_caller = vega_caller_address();
    let config = &mut ctx.accounts.config;
    config.set_inner(LiquidityConfig {
        version: ACCOUNT_VERSION,
        bump: ctx.bumps.config,
        admin: args.admin,
        pending_admin: Pubkey::default(),
        pause_authority: args.pause_authority,
        pending_pause_authority: Pubkey::default(),
        treasury: args.treasury,
        pending_treasury: Pubkey::default(),
        settlement_mint: mint,
        settlement_token_program: token_program,
        vega_caller,
        vega_vault_authority,
        vega_settlement_vault: ctx.accounts.vega_settlement_vault.key(),
        interface_version: INTERFACE_VERSION,
        global_paused: false,
        debt_paused: false,
        auction_paused: false,
        borrow_enabled: false,
        auction_enabled: false,
        liquidation_use_enabled: false,
        // Rates unset (base 0 keeps borrowing shut) until the admin sets them.
        debt_params: DebtParams {
            kink_utilisation_bps: DEFAULT_KINK_UTILISATION_BPS,
            ..DebtParams::default()
        },
        auto_repay_enabled: false,
        reserve_enabled: false,
        // Vega may reassess a line at settlement once reservations are on;
        // `reserve_enabled` (off) is the launch switch.
        settle_reassess_enabled: true,
        // No fee, no re-reservation, no per-record cap, no reserve step.
        line_params: LineParams::default(),
        sale_liquidation_fee_bps: 0,
        auction_fee_bps: 0,
        auctions_resumed_ts: 0,
        reserved: [0; 94],
    });

    emit!(Initialized {
        config: config.key(),
        admin: args.admin,
        pause_authority: args.pause_authority,
        treasury: args.treasury,
        settlement_mint: mint,
        settlement_token_program: token_program,
        vega_program: VEGA_PROGRAM_ID,
        vega_caller,
        vega_vault_authority,
        vega_settlement_vault: config.vega_settlement_vault,
        interface_version: INTERFACE_VERSION,
        ts: Clock::get()?.unix_timestamp,
    });
    Ok(())
}
