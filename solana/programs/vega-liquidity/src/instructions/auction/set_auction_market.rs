use anchor_lang::prelude::*;

use crate::caller::vega_collateral_haircut;
use crate::constants::{
    ACCOUNT_VERSION, AUCTION_MARKET_SEED, CONFIG_SEED, MAX_COLLATERAL_DECIMALS,
};
use crate::errors::LiquidityError;
use crate::events::AuctionMarketSet;
use crate::state::{AuctionMarket, AuctionMarketParams, LiquidityConfig};
use crate::token::{is_spl_token_program, load_mint, MINT_LEN};

#[derive(Accounts)]
pub struct SetAuctionMarket<'info> {
    #[account(
        seeds = [CONFIG_SEED],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, LiquidityConfig>>,

    #[account(address = config.admin @ LiquidityError::Unauthorized)]
    pub admin: Signer<'info>,

    #[account(mut)]
    pub payer: Signer<'info>,

    /// CHECK: checked in the handler: a base-layout mint of SPL Token or
    /// Token-2022, and not the USDaf mint.
    pub collateral_mint: UncheckedAccount<'info>,

    #[account(
        init_if_needed,
        payer = payer,
        space = AuctionMarket::LEN,
        seeds = [AUCTION_MARKET_SEED, collateral_mint.key().as_ref()],
        bump,
    )]
    pub auction_market: Box<Account<'info, AuctionMarket>>,

    pub system_program: Program<'info, System>,

    /// CHECK: Vega's collateral registry entry of the mint, at its canonical
    /// address (empty while the mint is not registered); checked in the
    /// handler (`vega_collateral_haircut`).
    pub collateral_asset: UncheckedAccount<'info>,
}

/// Creates or updates the auction market of one collateral mint. Admin
/// only; no pause gate because no money moves, so the admin can still change
/// the curve or disable a market while auctions are paused. A running lot
/// keeps the curve it copied at opening.
///
/// Only a mint at the 82-byte base layout is accepted: a mint with
/// Token-2022 extensions could charge a fee or run a hook on the collateral
/// transfer, so it cannot be auctioned. USDaf is never auctioned for itself.
/// The mint's token program and decimals and the lot counter are fixed at
/// creation; an update changes only the admin parameters. This is the only
/// place the mint is vetted: a lot copies the decimals from the market.
///
/// An enabled market's maximum discount must stay below the haircut Vega's
/// registry gives the mint (`DiscountNotBelowHaircut`): a liquidation sale
/// of a deficit (collateral counted for margin) repays `V × (1 - d)` per
/// purchase of value `V` while the haircut credit falls by `V × (1 - h)`, so
/// the deficit only shrinks while `d < h`. A maximum discount of 0 is also
/// accepted, whatever the haircut: a zero-haircut mint then sells at the
/// oracle price, which repays exactly the credit it removes. Vega's
/// collateral setters check the same pair from their side. A disabled
/// market opens no lot, and enabling it re-checks.
pub fn set_auction_market_handler(
    ctx: Context<SetAuctionMarket>,
    params: AuctionMarketParams,
) -> Result<()> {
    params.validate()?;
    let mint_info = ctx.accounts.collateral_mint.to_account_info();
    let mint = mint_info.key();
    require_keys_neq!(
        mint,
        ctx.accounts.config.settlement_mint,
        LiquidityError::UsdafNotSellable
    );
    let token_program = *mint_info.owner;
    require!(
        is_spl_token_program(&token_program),
        LiquidityError::InvalidMint
    );
    let mint_data = load_mint(&mint_info, &token_program)?;
    // The auction price math accepts at most this many decimals.
    require!(
        mint_data.decimals <= MAX_COLLATERAL_DECIMALS,
        LiquidityError::InvalidMint
    );
    require!(
        mint_info.data_len() == MINT_LEN,
        LiquidityError::UnsupportedMintExtension
    );

    let haircut = vega_collateral_haircut(&ctx.accounts.collateral_asset, &mint)?;
    if let Some(haircut_bps) = haircut {
        require!(
            !params.enabled
                || params.max_discount_bps < haircut_bps
                || params.max_discount_bps == 0,
            LiquidityError::DiscountNotBelowHaircut
        );
    }

    let market = &mut ctx.accounts.auction_market;
    // `init_if_needed` leaves a new market zeroed; a written one has a version.
    let created = market.version == 0;
    if created {
        market.version = ACCOUNT_VERSION;
        market.bump = ctx.bumps.auction_market;
        market.collateral_mint = mint;
        market.token_program = token_program;
        market.next_lot_id = 1;
        market.collateral_decimals = mint_data.decimals;
    }
    let old = market.params();
    market.set_params(&params);
    emit!(AuctionMarketSet {
        market: market.key(),
        collateral_mint: mint,
        created,
        old,
        new: params,
        ts: Clock::get()?.unix_timestamp,
    });
    Ok(())
}
