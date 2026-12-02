use anchor_lang::prelude::*;

use crate::caller::{require_vega_caller, require_vega_trader_account};
use crate::constants::{
    ACCOUNT_VERSION, AUCTION_MARKET_SEED, BPS_DENOMINATOR, COLLATERAL_LOT_SEED, CONFIG_SEED,
};
use crate::errors::LiquidityError;
use crate::events::LotOpened;
use crate::state::{AuctionMarket, CollateralLot, LiquidityConfig, LotKind};

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug)]
pub struct OpenLotArgs {
    pub interface_version: u16,
    pub kind: LotKind,
    /// USDaf atoms a forced lot must raise; 0 for a voluntary lot.
    pub target_proceeds: u64,
    /// Collateral atoms Vega has locked for the lot.
    pub quantity: u64,
    /// Voluntary limit price (USD per whole token, 6 decimals); 0 = none.
    /// Must be 0 for a forced lot.
    pub min_price_6dec: u64,
    /// Voluntary expiry (unix seconds); 0 = none. Must be 0 for a forced lot.
    pub expiry_ts: i64,
    /// Vega's liquidation event; set only for a `ForcedLiquidation` lot.
    pub liquidation_event: Pubkey,
    /// The collateral haircut in Vega's registry. This program cannot read
    /// Vega's registry; the value is bound by Vega's caller signature.
    pub haircut_bps: u16,
}

#[derive(Accounts)]
pub struct OpenLot<'info> {
    #[account(
        seeds = [CONFIG_SEED],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, LiquidityConfig>>,

    /// CHECK: must sign and be Vega's caller PDA; checked by
    /// `caller::require_vega_caller`.
    pub vega_caller: UncheckedAccount<'info>,

    #[account(mut)]
    pub payer: Signer<'info>,

    /// The market of the collateral mint, which it vetted at creation; the
    /// lot copies its curve and decimals, and its lot counter advances.
    #[account(
        mut,
        seeds = [AUCTION_MARKET_SEED, auction_market.collateral_mint.as_ref()],
        bump = auction_market.bump,
    )]
    pub auction_market: Box<Account<'info, AuctionMarket>>,

    /// CHECK: a Vega `TraderAccount` (owner, discriminator and size checked
    /// by `caller::require_vega_trader_account`); the lot's address is
    /// derived from it.
    pub trader_account: UncheckedAccount<'info>,

    /// One open lot per trader and mint: `init` refuses a second one.
    #[account(
        init,
        payer = payer,
        space = CollateralLot::LEN,
        seeds = [
                COLLATERAL_LOT_SEED,
                trader_account.key().as_ref(),
                auction_market.collateral_mint.as_ref(),
            ],
        bump,
    )]
    pub collateral_lot: Box<Account<'info, CollateralLot>>,

    pub system_program: Program<'info, System>,
}

/// The argument rules of each lot kind, checked before anything is written.
/// A forced lot sells toward a USDaf target and never expires or carries a
/// limit price; a voluntary lot sells a quantity, optionally above a limit
/// price and until an expiry; only a liquidation lot names a liquidation
/// event.
pub(crate) fn check_open_args(args: &OpenLotArgs, now: i64) -> Result<()> {
    require!(args.quantity > 0, LiquidityError::InvalidAuctionParams);
    require!(
        args.haircut_bps as u64 <= BPS_DENOMINATOR,
        LiquidityError::InvalidAuctionParams
    );
    let has_event = args.liquidation_event != Pubkey::default();
    match args.kind {
        LotKind::ForcedUncoveredLoss | LotKind::ForcedLiquidation => {
            require!(
                args.target_proceeds > 0
                    && args.min_price_6dec == 0
                    && args.expiry_ts == 0
                    && has_event == (args.kind == LotKind::ForcedLiquidation),
                LiquidityError::InvalidAuctionParams
            );
        }
        LotKind::Voluntary => {
            require!(
                args.target_proceeds == 0 && !has_event,
                LiquidityError::InvalidAuctionParams
            );
            require!(
                args.expiry_ts == 0 || args.expiry_ts > now,
                LiquidityError::InvalidAuctionParams
            );
        }
    }
    Ok(())
}

/// Opens a lot of `quantity` atoms of the market's collateral mint that
/// Vega has locked for `trader_account`. Vega only. The lot copies the market's curve
/// and the haircut Vega passes, so later market changes never reprice it,
/// and takes the market's next lot id.
///
/// Checks, in order: interface version (10005); Vega's caller (10004);
/// trader account (10016); global pause, auction pause, auction flag
/// (10006, 10055, 10054); market enabled (10056); the kind's argument rules
/// (10057); the market's lot counter not exhausted (10036).
pub fn open_lot_handler(ctx: Context<OpenLot>, args: OpenLotArgs) -> Result<()> {
    let a = ctx.accounts;
    // Version first: a caller built for another interface may lay out its
    // accounts differently, so nothing else it passed is read.
    require!(
        args.interface_version == a.config.interface_version,
        LiquidityError::InterfaceVersionMismatch
    );
    require_vega_caller(&a.config, &a.vega_caller.to_account_info())?;
    require_vega_trader_account(&a.trader_account.to_account_info())?;
    a.config.require_auction_open()?;
    require!(
        a.auction_market.enabled,
        LiquidityError::AuctionMarketDisabled
    );

    let now = Clock::get()?.unix_timestamp;
    check_open_args(&args, now)?;

    let market = &mut a.auction_market;
    let lot_id = market.take_lot_id()?;

    let lot = &mut a.collateral_lot;
    lot.version = ACCOUNT_VERSION;
    lot.bump = ctx.bumps.collateral_lot;
    lot.trader_account = a.trader_account.key();
    lot.collateral_mint = market.collateral_mint;
    lot.lot_id = lot_id;
    lot.kind = args.kind;
    lot.liquidation_event = args.liquidation_event;
    lot.opened_ts = now;
    lot.max_discount_bps = market.max_discount_bps;
    lot.ramp_secs = market.ramp_secs;
    lot.haircut_bps = args.haircut_bps;
    lot.target_proceeds = args.target_proceeds;
    lot.quantity_locked = args.quantity;
    lot.quantity_sold = 0;
    lot.proceeds_total = 0;
    lot.min_price_6dec = args.min_price_6dec;
    lot.expiry_ts = args.expiry_ts;
    lot.fills = 0;
    lot.rent_payer = a.payer.key();
    lot.collateral_decimals = market.collateral_decimals;

    emit!(LotOpened {
        lot: lot.key(),
        trader_account: lot.trader_account,
        mint: lot.collateral_mint,
        kind: lot.kind,
        target_proceeds: lot.target_proceeds,
        quantity: lot.quantity_locked,
        max_discount_bps: lot.max_discount_bps,
        ramp_secs: lot.ramp_secs,
        opened_ts: now,
        lot_id,
        haircut_bps: lot.haircut_bps,
        min_price_6dec: lot.min_price_6dec,
        expiry_ts: lot.expiry_ts,
        liquidation_event: lot.liquidation_event,
        rent_payer: lot.rent_payer,
    });
    Ok(())
}
