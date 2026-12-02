//! `return_held_collateral`: once nothing is owed out of an event's held
//! units any more (`HeldClaim::settled`, with the lenders' part capped at
//! the trader's live line record), anyone moves one record's units back
//! from the mint's recovery vault (signed by the ledger PDA, the vault's
//! token owner) to Vega's collateral vault and the trader's collateral list,
//! as a restore does (`held_sale` module docs). The record is emptied
//! (`restored_ts` = now, an open sale cleared) and the claim counts one
//! record fewer. Moves only what the record holds: a donation to the
//! recovery vault stays there.
//!
//! The lenders' figure is persisted at the live record: what the line
//! record no longer shows written off is not owed out of the units, so the
//! claim closes with no lender shortfall for it.
//!
//! Gated by Vega's global pause only: no sale happens, so the policy's
//! sale-stage pause and vega-liquidity's pauses are not read.
//!
//! Checks, in order: the account constraints (canonical root, pool, trader,
//! cash, collateral list, the registry entry of `mint`, its vault, the vault
//! authority, the mint the entry's, the entry's token program); funding
//! domain; pool, trader and cash bound (`Binding`); Vega's global pause
//! (`Paused`); the claim's event closed (`HeldEventOpen`) and the trader
//! neither locked nor held (`EventLocked`, `LiquidationHold`); the
//! collateral list bound; the held claim (`HeldClaimMismatch`) and the
//! record (`CollateralBinding`) bound, its units held (`UnitsNotHeld`,
//! `NothingToRecover`); the entry this root's and `mint`'s
//! (`CollateralBinding`), its mint and decimals (`InvalidMint`,
//! `InvalidMintDecimals`); the ledger and its vault (`CollateralBinding`);
//! the debt pool and the line record at their canonical addresses
//! (`LiquidityBinding`); nothing owed (`HeldClaimOwed`); a ninth mint on the
//! list (`TooManyCollateralMints`); both vaults holding at least their
//! mirrors (`CustodyMismatch`).
use crate::constants::{
    CASH_POOL_SEED, COLLATERAL_ASSET_SEED, FUNDING_CASH_SEED, FUNDING_COLLATERAL_SEED, TRADER_SEED,
    VAULT_AUTHORITY_SEED, VEGA_STATE_SEED,
};
use crate::{
    errors::{CollateralError, LiquidationRecoveryError, VegaError},
    events::HeldCollateralReturned,
    instructions::auction::held_sale::{
        bind_held_claim, bind_record, bind_recovery, live_lender_loss, require_held_units,
        require_held_window, require_room_for_mint, return_units_to_trader, UnitsBack,
    },
    instructions::collateral::collateral_value::require_collateral_list,
    instructions::liquidation::health_snapshot::require_cash,
    state::{
        check_mint_decimals,
        funding::{CashPool, FundingCash},
        CollateralAsset, CollateralRecovery, FundingCollateral, HeldClaim, RecoveredCollateral,
        TraderAccount, VegaState,
    },
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
#[instruction(epoch: u64, event_seq: u64, mint: Pubkey)]
pub struct ReturnHeldCollateral<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        seeds = [
            CASH_POOL_SEED,
            vega_state.key().as_ref(),
            vega_state.settlement_mint.as_ref(),
            &epoch.to_le_bytes(),
        ],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        seeds = [
            TRADER_SEED,
            trader_account.owner.as_ref(),
            &trader_account.account_index.to_le_bytes(),
        ],
        bump = trader_account.bump,
    )]
    pub trader_account: Box<Account<'info, TraderAccount>>,
    /// Writable: the return advances `health_seq`, as a restore does.
    #[account(
        mut,
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    /// The trader's collateral list; grows when the mint's entry is back.
    #[account(
        mut,
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = funding_collateral.bump,
    )]
    pub funding_collateral: Box<Account<'info, FundingCollateral>>,
    /// The event's held claim; its address is checked in the handler.
    #[account(mut)]
    pub held_claim: Box<Account<'info, HeldClaim>>,
    /// The event's record of `mint`, emptied; its address is checked in the
    /// handler.
    #[account(mut)]
    pub recovered: Box<Account<'info, RecoveredCollateral>>,
    /// The registry entry of `mint`: its vault, decimals, token program and
    /// the custody mirror the units rejoin.
    #[account(
        mut,
        seeds = [COLLATERAL_ASSET_SEED, vega_state.key().as_ref(), mint.as_ref()],
        bump = collateral_asset.bump,
    )]
    pub collateral_asset: Box<Account<'info, CollateralAsset>>,
    /// CHECK: the entry's mint; owner and decimals checked in the handler.
    #[account(
        address = mint @ CollateralError::CollateralBinding,
    )]
    pub collateral_mint: UncheckedAccount<'info>,
    /// CHECK: the entry's vault, owned by the vault authority (checked in
    /// the handler by `token_amount`).
    #[account(
        mut,
        address = collateral_asset.vault @ CollateralError::CollateralBinding,
    )]
    pub collateral_vault: UncheckedAccount<'info>,
    /// CHECK: canonical PDA that owns the collateral vault.
    #[account(
        seeds = [VAULT_AUTHORITY_SEED],
        bump,
    )]
    pub vault_authority: UncheckedAccount<'info>,
    /// The mint's recovery ledger; it signs the transfer out of its vault.
    #[account(mut)]
    pub recovery: Box<Account<'info, CollateralRecovery>>,
    /// CHECK: the ledger's token vault; mint, owner and address checked in
    /// the handler.
    #[account(mut)]
    pub recovery_vault: UncheckedAccount<'info>,
    /// CHECK: the entry's token program (classic SPL Token).
    #[account(
        address = collateral_asset.token_program @ VegaError::InvalidTokenProgram,
        executable,
    )]
    pub token_program: UncheckedAccount<'info>,
    /// CHECK: vega-liquidity's debt pool, checked by `debt_margin::load_pool`.
    pub debt_pool: UncheckedAccount<'info>,
    /// CHECK: the trader's line record at its canonical address (it may
    /// hold no account), checked by `debt_margin::load_record`.
    pub borrow_record: UncheckedAccount<'info>,
    /// Funds the collateral list's growth when the entry comes back.
    #[account(mut)]
    pub payer: Signer<'info>,
    pub system_program: Program<'info, System>,
}

pub fn return_held_collateral(
    ctx: Context<ReturnHeldCollateral>,
    epoch: u64,
    event_seq: u64,
    mint: Pubkey,
) -> Result<()> {
    crate::accounting_version::require_funding(&ctx.accounts.vega_state.to_account_info())?;
    let a = ctx.accounts;
    let root = a.vega_state.key();
    let pool = a.pool.key();
    let trader = a.trader_account.key();
    a.pool.require_binding(epoch, &root)?;
    require!(
        a.trader_account.vega_state == root,
        crate::clearing_core::ClearingError::Binding
    );
    require_cash(&a.cash, &pool, epoch, &trader)?;
    require!(!a.vega_state.global_pause, VegaError::Paused);
    let now = Clock::get()?.unix_timestamp;
    require_held_window(&a.cash, event_seq, now)?;
    require_collateral_list(&a.funding_collateral, pool, epoch, trader)?;
    bind_held_claim(
        &a.held_claim.key(),
        &a.held_claim,
        &pool,
        &trader,
        event_seq,
    )?;
    bind_record(
        &a.recovered.key(),
        &a.recovered,
        &pool,
        &trader,
        event_seq,
        &mint,
    )?;
    require_held_units(&a.recovered)?;
    let asset = &a.collateral_asset;
    require!(
        asset.vega_state == root && asset.mint == mint && mint != a.vega_state.settlement_mint,
        CollateralError::CollateralBinding
    );
    require_keys_eq!(
        *a.collateral_mint.owner,
        asset.token_program,
        CollateralError::InvalidMint
    );
    check_mint_decimals(&a.collateral_mint.try_borrow_data()?, asset.decimals)?;
    let recovery_before = bind_recovery(
        &a.recovery.key(),
        &a.recovery,
        &a.recovery_vault,
        &root,
        &mint,
        &a.token_program.key(),
    )?;
    let live = live_lender_loss(
        &a.debt_pool,
        &a.borrow_record,
        &a.vega_state.settlement_mint,
        &trader,
    )?;
    require!(
        a.held_claim.owed_now(live)? == 0,
        LiquidationRecoveryError::HeldClaimOwed
    );
    require_room_for_mint(&a.funding_collateral, &mint)?;

    let claim = &mut a.held_claim;
    claim.lender_owed = claim.lender_owed.min(live);
    let record = &mut a.recovered;
    record.clear_sale();
    let (units, _) = record.restore_out(now);
    return_units_to_trader(
        UnitsBack {
            root,
            token_program: &a.token_program.to_account_info(),
            collateral_mint: &a.collateral_mint.to_account_info(),
            collateral_vault: &a.collateral_vault.to_account_info(),
            vault_authority: a.vault_authority.key(),
            recovery_vault: &a.recovery_vault.to_account_info(),
            recovery: &mut a.recovery,
            collateral_asset: &mut a.collateral_asset,
            funding_collateral: &mut a.funding_collateral,
            payer: &a.payer.to_account_info(),
            system_program: &a.system_program.to_account_info(),
        },
        &mint,
        units,
        recovery_before,
    )?;
    a.held_claim.record_emptied()?;
    a.cash.bump_health_seq()?;
    emit!(HeldCollateralReturned {
        trader_account: trader,
        pool,
        event_seq,
        mint,
        units,
        records_left: a.held_claim.records_left,
    });
    Ok(())
}
