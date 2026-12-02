//! `mark_collateral_unsellable`: the liquidation key records a held mint the
//! event cannot sell, so the Sale stage moves on instead of waiting on
//! collateral nobody can buy. Moves nothing: the units of a recorded mint
//! go to the mint's recovery vault (`recover_unsellable_collateral`) before
//! the event may leave Sale for LenderLoss or Insurance, so the trader never
//! keeps collateral while the lenders or the insurance fund take its loss.
//!
//! A mint is unsellable now when (checked in this order):
//! - no auction market exists at its canonical vega-liquidity address
//!   (`NoAuctionMarket`), or its market is disabled (`MarketDisabled`):
//!   no lot can open;
//! - its price feed was last published longer ago than the policy's
//!   `feed_silent_secs` (an hour by default, at least an hour) and than a
//!   lot of it lives (twice the market's ramp, `liquidation_sale::lot_expiry`)
//!   (`FeedSilent`): a short outage is not a reason.
//!
//! A deficit sale refused because the market's maximum discount is at or
//! above the mint's haircut (`DiscountNotBelowHaircut` at the open) is not a
//! reason: the collateral still sells for something, and writing the loan
//! off while the trader keeps it would make the lenders lose what the
//! collateral could pay. The admin lowers the market's maximum discount and
//! the sale goes on.
//!
//! A lot that reaches the end of its life without selling a unit records its
//! mint through the key's `Expired` cancel instead (`ExpiredUnsold`).
//!
//! Checks, in order: the account constraints; funding domain; pool, config,
//! policy, trader and cash bound (`Binding`); the liquidation key
//! (`NotLiquidationKey`); purchases possible: Vega's global pause
//! (`Paused`), vega-liquidity's config canonical (`LiquidityBinding`) and its
//! pauses and auction flag (`AuctionsClosed`; a mint that found no buyer
//! while no one could buy is not unsellable); policy enabled
//! (`PolicyDisabled`); the sale-stage pause bit clear (`StagePaused`); the
//! trader's open event (`EventMismatch`) at Sale (`WrongStage`); the
//! collateral list bound; units of `mint` held (`InsufficientCollateral`);
//! no event lot of `mint` open (`LotsStillOpen`: the key cancels it first);
//! the price account the entry's (`OracleBinding`), the auction market at
//! its canonical address (`LiquidityBinding`); then a reason above holds and the mint is not yet recorded
//! (`CollateralSellable` otherwise).
use crate::constants::{
    FUNDING_CASH_SEED, FUNDING_COLLATERAL_SEED, CASH_POOL_SEED, LIQUIDATION_POLICY_SEED,
    PROTOCOL_CONFIG_SEED, VEGA_STATE_SEED,
};
use crate::{
    clearing_core::ClearingError,
    errors::{CollateralError, LiquidationError, VegaError},
    events::{CollateralMarkedUnsellable, UnsellableReason},
    instructions::auction::{bound_market, require_purchases_possible},
    instructions::auction::liquidation_sale::lot_expiry,
    instructions::collateral::collateral_value::require_collateral_list,
    instructions::liquidation::event_steps::{load_event, store_event},
    instructions::liquidation::health_snapshot::require_cash,
    oracle_feed,
    state::{
        config::{ProtocolConfig, PROTOCOL_CONFIG_VERSION},
        funding::{FundingCash, CashPool},
        CollateralAsset, FundingCollateral, LiquidationPolicy, LiquidationStage, TraderAccount,
        VegaState, COLLATERAL_ASSET_SEED, PAUSE_SALE_STAGE,
    },
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
#[instruction(epoch: u64, mint: Pubkey)]
pub struct MarkCollateralUnsellable<'info> {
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
        seeds = [CASH_POOL_SEED, vega_state.key().as_ref(), vega_state.settlement_mint.as_ref(), &epoch.to_le_bytes()],
        bump = pool.bump,
    )]
    pub pool: Box<Account<'info, CashPool>>,
    #[account(
        seeds = [LIQUIDATION_POLICY_SEED, vega_state.key().as_ref(), pool.key().as_ref()],
        bump = policy.bump,
    )]
    pub policy: Box<Account<'info, LiquidationPolicy>>,
    pub trader_account: Box<Account<'info, TraderAccount>>,
    #[account(
        seeds = [FUNDING_CASH_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = cash.bump,
    )]
    pub cash: Box<Account<'info, FundingCash>>,
    #[account(
        seeds = [FUNDING_COLLATERAL_SEED, pool.key().as_ref(), trader_account.key().as_ref()],
        bump = funding_collateral.bump,
    )]
    pub funding_collateral: Box<Account<'info, FundingCollateral>>,
    /// CHECK: the trader's open event, loaded and bound to the lock in the
    /// handler (`EventMismatch` otherwise).
    #[account(mut)]
    pub event: UncheckedAccount<'info>,
    /// The registry entry of `mint`: haircut and price binding.
    #[account(
        seeds = [COLLATERAL_ASSET_SEED, vega_state.key().as_ref(), mint.as_ref()],
        bump = collateral_asset.bump,
    )]
    pub collateral_asset: Box<Account<'info, CollateralAsset>>,
    /// CHECK: the entry's price account (key and owner checked in the
    /// handler).
    pub collateral_oracle: UncheckedAccount<'info>,
    /// CHECK: vega-liquidity's auction market of `mint` at its canonical
    /// address, or an empty account there (`bound_market`).
    pub auction_market: UncheckedAccount<'info>,
    /// CHECK: vega-liquidity's config, canonical
    /// (`require_purchases_possible`): its pauses and auction flag.
    pub liquidity_config: UncheckedAccount<'info>,
    /// The liquidation key.
    pub signer: Signer<'info>,
}

pub fn mark_collateral_unsellable<'info>(
    ctx: Context<'_, '_, '_, 'info, MarkCollateralUnsellable<'info>>,
    epoch: u64,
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
    require_purchases_possible(&a.vega_state, &a.liquidity_config.to_account_info())?;
    require!(a.policy.enabled, LiquidationError::PolicyDisabled);
    require!(
        a.policy.pause_bits & PAUSE_SALE_STAGE == 0,
        LiquidationError::StagePaused
    );
    let event_ai = a.event.to_account_info();
    let mut event = load_event(&event_ai, &trader, &pool, &a.cash)?;
    require!(event.stage == LiquidationStage::Sale, LiquidationError::WrongStage);
    require_collateral_list(&a.funding_collateral, pool, epoch, trader)?;
    require!(
        a.funding_collateral.balance(&mint) > 0,
        CollateralError::InsufficientCollateral
    );
    require!(
        event.lots.iter().all(|l| l.mint != mint),
        LiquidationError::LotsStillOpen
    );
    let now = Clock::get()?.unix_timestamp;
    let reason = unsellable_reason(
        &a.collateral_asset,
        &a.collateral_oracle,
        &a.auction_market,
        &mint,
        a.policy.feed_silent_secs,
        now,
    )?;
    let Some(reason) = reason.filter(|_| !event.unsellable(&mint)) else {
        return err!(LiquidationError::CollateralSellable);
    };
    event.record_unsellable(mint)?;
    event.last_progress_ts = now;
    store_event(&event_ai, &event)?;
    emit!(CollateralMarkedUnsellable {
        trader_account: trader,
        event_seq: event.event_seq,
        mint,
        reason,
    });
    Ok(())
}

/// The first reason `mint` cannot be sold now (module docs), or none:
/// `asset` is its registry entry, `oracle` the entry's price account
/// (`OracleBinding` otherwise), `market_ai` its auction market's canonical
/// address (`LiquidityBinding` otherwise; no account there is no market).
/// Also re-checked by `recover_unsellable_collateral` at the recovery.
#[inline(never)]
pub(crate) fn unsellable_reason(
    asset: &CollateralAsset,
    oracle: &AccountInfo,
    market_ai: &AccountInfo,
    mint: &Pubkey,
    feed_silent_secs: u32,
    now: i64,
) -> Result<Option<UnsellableReason>> {
    require!(
        oracle.key() == asset.oracle && *oracle.owner == asset.oracle_owner,
        CollateralError::OracleBinding
    );
    let Some(market) = bound_market(market_ai, mint, true)? else {
        return Ok(Some(UnsellableReason::NoAuctionMarket));
    };
    if !market.enabled {
        return Ok(Some(UnsellableReason::MarketDisabled));
    }
    let published = oracle_feed::publish_ts(&oracle.try_borrow_data()?)?;
    // Never published, or silent for the policy's threshold and for at least
    // a lot's life.
    if published == 0 {
        return Ok(Some(UnsellableReason::FeedSilent));
    }
    let threshold = published
        .checked_add(i64::from(feed_silent_secs))
        .ok_or_else(|| error!(VegaError::MathOverflow))?;
    if lot_expiry(published, market.ramp_secs)?.max(threshold) <= now {
        return Ok(Some(UnsellableReason::FeedSilent));
    }
    Ok(None)
}
