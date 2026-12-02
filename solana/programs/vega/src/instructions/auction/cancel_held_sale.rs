//! `cancel_held_sale`: the liquidation key clears an open held sale while
//! no buyer can buy its units (`held_sale` module docs): the policy's
//! sale-stage pause is set, the trader is locked in an event or held before
//! one (`held_buy_blocked`), or the mint cannot sell: no auction market, a
//! disabled one, a feed silent for the policy's threshold
//! (`mark_collateral_unsellable::unsellable_reason`) or a price not usable
//! now. A later `open_held_sale` restarts the curve from a 0 discount, so a
//! sale whose curve ran on while nobody could buy never sells at that
//! depth. No token moves.
//!
//! Checks, in order: the account constraints (canonical root, config, pool,
//! policy, trader, cash, the registry entry of `mint`); funding domain;
//! pool, config, policy, trader and cash bound (`Binding`); the liquidation
//! key (`NotLiquidationKey`); Vega's global pause (`Paused`); the held
//! claim (`HeldClaimMismatch`) and the record (`CollateralBinding`) bound;
//! a sale open on the record (`HeldSaleNotOpen`); the entry this root's and
//! `mint`'s (`CollateralBinding`), its price account (`OracleBinding`) and
//! the auction market at its canonical address (`LiquidityBinding`); a
//! block on every buyer now (`CollateralSellable` while the sale can sell).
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
    events::{HeldSaleBlock, HeldSaleCancelled},
    instructions::auction::held_sale::{bind_held_claim, bind_record, held_buy_blocked},
    instructions::auction::mark_collateral_unsellable::unsellable_reason,
    instructions::auction::read_price,
    instructions::liquidation::health_snapshot::require_cash,
    state::{
        config::{ProtocolConfig, PROTOCOL_CONFIG_VERSION},
        funding::{CashPool, FundingCash},
        CollateralAsset, HeldClaim, LiquidationPolicy, RecoveredCollateral, TraderAccount,
        VegaState,
    },
};
use anchor_lang::prelude::*;

#[derive(Accounts)]
#[instruction(epoch: u64, event_seq: u64, mint: Pubkey)]
pub struct CancelHeldSale<'info> {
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
    /// The feed-silence threshold and the sale-stage pause.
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
    /// The event's held claim; its address is checked in the handler.
    pub held_claim: Box<Account<'info, HeldClaim>>,
    /// The record whose sale is cleared; its address is checked in the
    /// handler.
    #[account(mut)]
    pub recovered: Box<Account<'info, RecoveredCollateral>>,
    #[account(
        seeds = [COLLATERAL_ASSET_SEED, vega_state.key().as_ref(), mint.as_ref()],
        bump = collateral_asset.bump,
    )]
    pub collateral_asset: Box<Account<'info, CollateralAsset>>,
    /// CHECK: the entry's price account (`OracleBinding`).
    pub collateral_oracle: UncheckedAccount<'info>,
    /// CHECK: the mint's auction market at its canonical vega-liquidity
    /// address, checked by `unsellable_reason`.
    pub auction_market: UncheckedAccount<'info>,
    /// The liquidation key.
    pub signer: Signer<'info>,
}

pub fn cancel_held_sale(
    ctx: Context<CancelHeldSale>,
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
    require!(
        a.recovered.sale_open(),
        LiquidationRecoveryError::HeldSaleNotOpen
    );
    let asset = &a.collateral_asset;
    require!(
        asset.vega_state == root && asset.mint == mint,
        CollateralError::CollateralBinding
    );
    let now = Clock::get()?.unix_timestamp;
    let Some(reason) = cancel_reason(a, &mint, now)? else {
        return err!(LiquidationError::CollateralSellable);
    };
    a.recovered.clear_sale();
    emit!(HeldSaleCancelled {
        trader_account: trader,
        pool,
        event_seq,
        mint,
        reason,
    });
    Ok(())
}

/// Why no buyer can buy now, if nothing can: a block whose end is
/// recorded (`held_buy_blocked`), else the mint unsellable
/// (`unsellable_reason`), else its price unusable now (`read_price`'s
/// `AuctionPriceUnavailable`). The price account and the market are bound
/// either way (`OracleBinding`, `LiquidityBinding`).
fn cancel_reason(a: &CancelHeldSale, mint: &Pubkey, now: i64) -> Result<Option<HeldSaleBlock>> {
    let asset = &a.collateral_asset;
    let unsellable = unsellable_reason(
        asset,
        &a.collateral_oracle,
        &a.auction_market,
        mint,
        a.policy.feed_silent_secs,
        now,
    )?;
    if let Some(block) = held_buy_blocked(a.policy.pause_bits, &a.cash, now) {
        return Ok(Some(block));
    }
    if let Some(reason) = unsellable {
        return Ok(Some(reason.into()));
    }
    match read_price(asset, &a.collateral_oracle) {
        Ok(_) => Ok(None),
        Err(e) if e == error!(CollateralAuctionError::AuctionPriceUnavailable) => {
            Ok(Some(HeldSaleBlock::PriceUnavailable))
        }
        Err(e) => Err(e),
    }
}
