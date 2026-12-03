//! `add_collateral_asset`: create a mint's collateral registry entry in the
//! given starting status (the settlement entry must start Active).
//!
//! The settlement entry (the root's USDaf mint) binds the pool's existing USDaf
//! vault and has no haircut and no price binding. Any other mint gets a new
//! vault, `["collateral_vault", entry]`, owned by `["vault_authority"]`, and a
//! price account checked by one fresh read. Only classic SPL Token mints are
//! accepted, and the mint's freeze authority must be the expected one.
use crate::constants::{VAULT_AUTHORITY_SEED, VEGA_STATE_SEED};
use crate::{
    errors::{CollateralError, VegaError},
    events::CollateralAssetAdded,
    instructions::admin::clearing_funding_state::CASH_POOL_SEED,
    instructions::auction::require_auction_discount,
    instructions::collateral::collateral_custody::{
        create_token_vault, require_classic_mint, require_fresh_oracle,
    },
    state::{
        check_params, funding::CashPool, parse_mint, CollateralAsset, CollateralAssetParams,
        CollateralStatus, VegaState, COLLATERAL_ASSET_SEED, COLLATERAL_ASSET_VERSION,
        COLLATERAL_VAULT_SEED, MAX_COLLATERAL_DECIMALS, PRICE_SOURCE_ORACLE, SETTLEMENT_DECIMALS,
    },
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
pub struct AddCollateralAsset<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    /// CHECK: classic SPL mint; owner, layout, decimals and freeze authority checked in the handler.
    pub mint: UncheckedAccount<'info>,
    #[account(
        init,
        payer = payer,
        space = CollateralAsset::LEN,
        seeds = [COLLATERAL_ASSET_SEED, vega_state.key().as_ref(), mint.key().as_ref()],
        bump,
    )]
    pub collateral_asset: Box<Account<'info, CollateralAsset>>,
    /// The pool's USDaf vault for the settlement entry; otherwise the
    /// `["collateral_vault", entry]` PDA, created and initialised here.
    /// CHECK: key checked against the pool or the derived PDA in the handler.
    #[account(mut)]
    pub vault: UncheckedAccount<'info>,
    /// CHECK: canonical PDA that owns every Vega vault; holds no data.
    #[account(
        seeds = [VAULT_AUTHORITY_SEED],
        bump,
    )]
    pub vault_authority: UncheckedAccount<'info>,
    /// Settlement entry only: the pool whose USDaf vault the entry binds.
    pub pool: Option<Box<Account<'info, CashPool>>>,
    /// CHECK: other mints only: the price account, checked in the handler.
    pub oracle: Option<UncheckedAccount<'info>>,
    /// CHECK: must be the classic SPL Token program.
    pub token_program: UncheckedAccount<'info>,
    #[account(constraint = authority.key() == vega_state.authority @ VegaError::Unauthorized)]
    pub authority: Signer<'info>,
    /// Funds rent, so the config authority (a multisig) only signs.
    #[account(mut)]
    pub payer: Signer<'info>,
    pub system_program: Program<'info, System>,
    /// Writable: the change advances `risk_epoch`, so a health snapshot
    /// read under the old setting is refused.
    #[account(
        mut,
        seeds = [crate::constants::PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, crate::state::config::ProtocolConfig>>,
    /// CHECK: any mint but the settlement mint: vega-liquidity's auction
    /// market of the mint at its canonical address (empty while none
    /// exists); checked in the handler: an enabled market's maximum discount
    /// must stay below the haircut. None for the settlement entry, which is
    /// never auctioned.
    pub auction_market: Option<UncheckedAccount<'info>>,
}

pub fn add_collateral_asset(
    ctx: Context<AddCollateralAsset>,
    params: CollateralAssetParams,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    let root = a.vega_state.key();
    let mint_key = a.mint.key();
    let settlement = mint_key == a.vega_state.settlement_mint;
    // The core build holds no collateral but USDaf: only its settlement
    // entry may be added.
    #[cfg(not(feature = "borrow-auction"))]
    require!(settlement, CollateralError::InvalidCollateralParams);
    require_classic_mint(&a.mint, &a.token_program)?;
    let (decimals, freeze) = parse_mint(&a.mint.try_borrow_data()?)?;
    require!(
        decimals <= MAX_COLLATERAL_DECIMALS && (!settlement || decimals == SETTLEMENT_DECIMALS),
        CollateralError::InvalidMintDecimals
    );
    require!(
        freeze == params.freeze_authority,
        CollateralError::FreezeAuthorityMismatch
    );

    let entry_key = a.collateral_asset.key();
    let mut entry = CollateralAsset {
        version: COLLATERAL_ASSET_VERSION,
        vega_state: root,
        mint: mint_key,
        token_program: a.token_program.key(),
        decimals,
        status: params.status,
        haircut_bps: params.haircut_bps,
        max_account_share_bps: params.max_account_share_bps,
        oracle: Pubkey::default(),
        oracle_owner: params.oracle_owner,
        max_staleness_secs: params.max_staleness_secs,
        max_conf_bps: params.max_conf_bps,
        deposit_cap: params.deposit_cap,
        max_per_account: params.max_per_account,
        vault: a.vault.key(),
        total_deposited: 0,
        freeze_authority: params.freeze_authority,
        bump: ctx.bumps.collateral_asset,
        // Starts unset and oracle-priced. No instruction changes these yet;
        // the threshold and rate-guard setters are still to be built.
        liquidation_threshold_bps: 0,
        price_source: PRICE_SOURCE_ORACLE,
        rate_anchor: 0,
        rate_anchor_ts: 0,
        max_rate_growth_bps_per_year: 0,
        max_rate_step_bps: 0,
        min_refresh_secs: 0,
        max_rate_drop_bps: 0,
        reserved: [0; 35],
    };

    if settlement {
        // USDaf deposits need an Active entry from the start.
        require!(
            a.oracle.is_none() && params.status == CollateralStatus::Active,
            CollateralError::InvalidCollateralParams
        );
        check_params(&entry, true)?;
        let pool = a
            .pool
            .as_ref()
            .ok_or_else(|| error!(CollateralError::CollateralBinding))?;
        let canonical = Pubkey::create_program_address(
            &[
                CASH_POOL_SEED,
                root.as_ref(),
                mint_key.as_ref(),
                &pool.epoch.to_le_bytes(),
                &[pool.bump],
            ],
            &crate::ID,
        );
        require!(
            canonical.ok() == Some(pool.key())
                && pool.version == crate::state::funding::CASH_POOL_VERSION
                && pool.vega_state == root
                && pool.quote_mint == mint_key
                && pool.vault_token_account == a.vault.key(),
            CollateralError::CollateralBinding
        );
    } else {
        require!(a.pool.is_none(), CollateralError::CollateralBinding);
        let oracle = a
            .oracle
            .as_ref()
            .ok_or_else(|| error!(CollateralError::OracleBinding))?;
        entry.oracle = oracle.key();
        check_params(&entry, false)?;
        require_fresh_oracle(&entry, oracle)?;
        let (vault, bump) =
            Pubkey::find_program_address(&[COLLATERAL_VAULT_SEED, entry_key.as_ref()], &crate::ID);
        require_keys_eq!(a.vault.key(), vault, CollateralError::CollateralBinding);
        create_vault(a, bump)?;
    }
    require_auction_discount(a.auction_market.as_ref(), settlement, &mint_key, entry.haircut_bps)?;
    let settlement_mint = a.vega_state.settlement_mint;
    a.config
        .track_unthresholded(false, entry.lacks_threshold(settlement_mint))?;
    a.collateral_asset.set_inner(entry);

    let e = &a.collateral_asset;
    emit!(CollateralAssetAdded {
        vega_state: root,
        collateral_asset: entry_key,
        mint: mint_key,
        vault: e.vault,
        settlement,
        status: e.status,
        decimals,
        haircut_bps: e.haircut_bps,
        max_account_share_bps: e.max_account_share_bps,
        oracle: e.oracle,
        oracle_owner: e.oracle_owner,
        max_staleness_secs: e.max_staleness_secs,
        max_conf_bps: e.max_conf_bps,
        deposit_cap: e.deposit_cap,
        max_per_account: e.max_per_account,
        freeze_authority: e.freeze_authority,
        authority: a.authority.key(),
    });
    a.config.bump_risk_epoch()?;
    Ok(())
}

/// Creates the entry's vault at its PDA and initialises it for the mint, owned
/// by the vault authority (`collateral_custody::create_token_vault`).
fn create_vault(a: &AddCollateralAsset, bump: u8) -> Result<()> {
    let entry_key = a.collateral_asset.key();
    let seeds: &[&[u8]] = &[COLLATERAL_VAULT_SEED, entry_key.as_ref(), &[bump]];
    create_token_vault(
        &a.vault.to_account_info(),
        &a.mint.to_account_info(),
        &a.token_program.to_account_info(),
        &a.payer.to_account_info(),
        &a.system_program.to_account_info(),
        seeds,
        a.vault_authority.key,
    )
}
