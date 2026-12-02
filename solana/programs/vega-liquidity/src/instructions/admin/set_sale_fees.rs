use anchor_lang::prelude::*;

use crate::constants::{CONFIG_SEED, MAX_SALE_FEE_BPS};
use crate::errors::LiquidityError;
use crate::events::SaleFeesChanged;
use crate::state::LiquidityConfig;

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, Default)]
pub struct SaleFeesArgs {
    /// To Vega's insurance fund, in bps of the loss and deficit a forced
    /// sale pays.
    pub sale_liquidation_fee_bps: u16,
    /// Into the debt pool, in bps of the same base.
    pub auction_fee_bps: u16,
}

#[derive(Accounts)]
pub struct SetSaleFees<'info> {
    #[account(
        mut,
        seeds = [CONFIG_SEED],
        bump = config.bump,
    )]
    pub config: Account<'info, LiquidityConfig>,

    #[account(address = config.admin @ LiquidityError::Unauthorized)]
    pub admin: Signer<'info>,
}

/// Each fee is at most `MAX_SALE_FEE_BPS` (`InvalidAuctionParams`).
pub(crate) fn check_sale_fees(args: &SaleFeesArgs) -> Result<()> {
    require!(
        args.sale_liquidation_fee_bps <= MAX_SALE_FEE_BPS && args.auction_fee_bps <= MAX_SALE_FEE_BPS,
        LiquidityError::InvalidAuctionParams
    );
    Ok(())
}

/// Sets both forced-sale fees. Admin only. Vega reads them when it opens a
/// forced lot, so a change never reprices a running lot.
pub fn set_sale_fees_handler(ctx: Context<SetSaleFees>, args: SaleFeesArgs) -> Result<()> {
    check_sale_fees(&args)?;
    let config = &mut ctx.accounts.config;
    let previous_sale_liquidation_fee_bps = config.sale_liquidation_fee_bps;
    let previous_auction_fee_bps = config.auction_fee_bps;
    config.sale_liquidation_fee_bps = args.sale_liquidation_fee_bps;
    config.auction_fee_bps = args.auction_fee_bps;
    emit!(SaleFeesChanged {
        sale_liquidation_fee_bps: args.sale_liquidation_fee_bps,
        auction_fee_bps: args.auction_fee_bps,
        previous_sale_liquidation_fee_bps,
        previous_auction_fee_bps,
        ts: Clock::get()?.unix_timestamp,
    });
    Ok(())
}
