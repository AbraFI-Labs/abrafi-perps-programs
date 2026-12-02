//! `open_held_sale`: the liquidation key starts a held sale of one record's
//! units (`held_sale` module docs). The curve is copied into the record from
//! the mint's auction market (maximum discount, ramp) and its registry entry
//! (haircut, decimals), so a later change of either never reprices a running
//! sale, and runs from now. No token moves.
//!
//! Checks, in order: the account constraints (canonical root, config, pool,
//! policy, trader, cash, the registry entry of `mint`); funding domain; pool,
//! config, policy, trader and cash bound (`Binding`); the liquidation key
//! (`NotLiquidationKey`); Vega's global pause (`Paused`; the soft pause does
//! not stop a held sale); the policy's sale-stage pause (`StagePaused`; an
//! operator who stops sales stops held sales too; `policy.enabled` is not
//! read, so repaying the claimants never depends on liquidation being
//! switched on); vega-liquidity's config canonical (`LiquidityBinding`) with
//! its auctions open (its program-wide pause, auction pause and auction flag:
//! its own codes); the claim's event closed (`HeldEventOpen`) and the trader
//! neither locked nor held (`EventLocked`, `LiquidationHold`); the held claim
//! (`HeldClaimMismatch`) and the record (`CollateralBinding`) bound, the
//! record's units held for the claim (`UnitsNotHeld`) and not empty
//! (`NothingToRecover`), no sale open on it (`HeldSaleOpen`); the entry this
//! root's and `mint`'s (`CollateralBinding`); its price account
//! (`OracleBinding`), the auction market at its canonical address
//! (`LiquidityBinding`), enabled, and the price usable now
//! (`MintStillUnsellable`); the debt pool and the trader's line record at
//! their canonical addresses (`LiquidityBinding`); something still owed with
//! the lenders' part at the live record (`HeldClaimSettled`: return the units
//! instead).
use crate::constants::{
    CASH_POOL_SEED, COLLATERAL_ASSET_SEED, FUNDING_CASH_SEED, LIQUIDATION_POLICY_SEED,
    PROTOCOL_CONFIG_SEED, VEGA_STATE_SEED,
};
use crate::{
    clearing_core::ClearingError,
    errors::{
        CollateralAuctionError, CollateralError, LiquidationError, LiquidationRecoveryError,
        VegaError,
    },
    events::HeldSaleOpened,
    instructions::auction::held_sale::{
        bind_held_claim, bind_record, live_lender_loss, require_held_units, require_held_window,
    },
    instructions::auction::{bound_market, read_price},
    instructions::debt::debt_margin,
    instructions::liquidation::health_snapshot::require_cash,
    state::{
        config::{ProtocolConfig, PROTOCOL_CONFIG_VERSION},
        funding::{CashPool, FundingCash},
        CollateralAsset, HeldClaim, LiquidationPolicy, RecoveredCollateral, TraderAccount,
        VegaState, PAUSE_SALE_STAGE,
    },
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
#[instruction(epoch: u64, event_seq: u64, mint: Pubkey)]
pub struct OpenHeldSale<'info> {
    #[account(
        seeds = [VEGA_STATE_SEED],
        bump = vega_state.bump,
    )]
    pub vega_state: Box<Account<'info, VegaState>>,
    #[account(
        seeds = [PROTOCOL_CONFIG_SEED, vega_state.key().as_ref()],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, ProtocolConfig>>,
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
    /// Its sale-stage pause stops held sales too.
    #[account(
        seeds = [LIQUIDATION_POLICY_SEED, vega_state.key().as_ref(), pool.key().as_ref()],
        bump = policy.bump,
    )]
    pub policy: Box<Account<'info, LiquidationPolicy>>,
    pub trader_account: Box<Account<'info, TraderAccount>>,
    /// The trader's lock and hold.
    #[account(
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    /// The event's held claim; its address is checked in the handler
    /// (`HeldClaimMismatch`).
    pub held_claim: Box<Account<'info, HeldClaim>>,
    /// The event's record of `mint`, which the sale's curve is copied into;
    /// its address is checked in the handler (`CollateralBinding`).
    #[account(mut)]
    pub recovered: Box<Account<'info, RecoveredCollateral>>,
    /// The registry entry of `mint`: haircut, decimals and price account.
    #[account(
        seeds = [COLLATERAL_ASSET_SEED, vega_state.key().as_ref(), mint.as_ref()],
        bump = collateral_asset.bump,
    )]
    pub collateral_asset: Box<Account<'info, CollateralAsset>>,
    /// CHECK: the entry's price account (`OracleBinding`).
    pub collateral_oracle: UncheckedAccount<'info>,
    /// CHECK: the mint's auction market at its canonical vega-liquidity
    /// address, checked by `bound_market`.
    pub auction_market: UncheckedAccount<'info>,
    /// CHECK: vega-liquidity's config, checked by `debt_margin::load_config`.
    pub liquidity_config: UncheckedAccount<'info>,
    /// CHECK: vega-liquidity's debt pool, checked by `debt_margin::load_pool`.
    pub debt_pool: UncheckedAccount<'info>,
    /// CHECK: the trader's line record at its canonical address (it may
    /// hold no account), checked by `debt_margin::load_record`.
    pub borrow_record: UncheckedAccount<'info>,
    /// The liquidation key.
    pub signer: Signer<'info>,
}

pub fn open_held_sale(
    ctx: Context<OpenHeldSale>,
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
        a.config.version == PROTOCOL_CONFIG_VERSION
            && a.policy.pool == pool
            && a.trader_account.vega_state == root,
        ClearingError::Binding
    );
    require_cash(&a.cash, &pool, epoch, &trader)?;
    require!(
        a.config.is_liquidation_signer(&a.signer.key()),
        LiquidationError::NotLiquidationKey
    );
    require!(!a.vega_state.global_pause, VegaError::Paused);
    require!(
        a.policy.pause_bits & PAUSE_SALE_STAGE == 0,
        LiquidationError::StagePaused
    );
    let settlement_mint = a.vega_state.settlement_mint;
    let liquidity = debt_margin::load_config(&a.liquidity_config, &settlement_mint)?;
    liquidity.require_auction_open()?;
    let now = Clock::get()?.unix_timestamp;
    require_held_window(&a.cash, event_seq, now)?;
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
    require!(
        !a.recovered.sale_open(),
        LiquidationRecoveryError::HeldSaleOpen
    );
    let asset = &a.collateral_asset;
    require!(
        asset.vega_state == root && asset.mint == mint && mint != settlement_mint,
        CollateralError::CollateralBinding
    );
    require!(
        a.collateral_oracle.key() == asset.oracle
            && *a.collateral_oracle.owner == asset.oracle_owner,
        CollateralError::OracleBinding
    );
    let market = bound_market(&a.auction_market, &mint, true)?;
    let usable = match read_price(asset, &a.collateral_oracle) {
        Ok(_) => true,
        Err(e) if e == error!(CollateralAuctionError::AuctionPriceUnavailable) => false,
        Err(e) => return Err(e),
    };
    let Some(market) = market.filter(|m| m.enabled && usable) else {
        return err!(LiquidationRecoveryError::MintStillUnsellable);
    };
    let live = live_lender_loss(&a.debt_pool, &a.borrow_record, &settlement_mint, &trader)?;
    let owed = a.held_claim.owed_now(live)?;
    require!(owed > 0, LiquidationRecoveryError::HeldClaimSettled);

    let record = &mut a.recovered;
    record.open_sale(
        now,
        market.max_discount_bps,
        market.ramp_secs,
        asset.haircut_bps,
        asset.decimals,
    );
    emit!(HeldSaleOpened {
        trader_account: trader,
        pool,
        event_seq,
        mint,
        opened_ts: now,
        max_discount_bps: market.max_discount_bps,
        ramp_secs: market.ramp_secs,
        haircut_bps: asset.haircut_bps,
        units: record.units,
        owed,
    });
    Ok(())
}
