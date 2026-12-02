use anchor_lang::prelude::*;

use crate::caller::require_vega_caller;
use crate::constants::{COLLATERAL_LOT_SEED, CONFIG_SEED};
use crate::errors::LiquidityError;
use crate::events::LotConverted;
use crate::state::{CollateralLot, LiquidityConfig, LotKind};

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug)]
pub struct ConvertLotArgs {
    pub interface_version: u16,
    pub lot_id: u64,
    /// The liquidation event taking the lot over.
    pub liquidation_event: Pubkey,
    /// USDaf atoms the lot must raise in total, counted against
    /// `proceeds_total`, which keeps what the lot has already raised.
    pub target_proceeds: u64,
    /// Collateral atoms locked for the lot in total, sold atoms included.
    pub quantity: u64,
}

#[derive(Accounts)]
pub struct ConvertLot<'info> {
    #[account(
        seeds = [CONFIG_SEED],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, LiquidityConfig>>,

    /// CHECK: must sign and be Vega's caller PDA; checked by
    /// `caller::require_vega_caller`.
    pub vega_caller: UncheckedAccount<'info>,

    #[account(
        mut,
        seeds = [
                COLLATERAL_LOT_SEED,
                collateral_lot.trader_account.as_ref(),
                collateral_lot.collateral_mint.as_ref(),
            ],
        bump = collateral_lot.bump,
    )]
    pub collateral_lot: Box<Account<'info, CollateralLot>>,
}

/// Lot identity, kind and the new terms.
pub(crate) fn check_convert(lot: &CollateralLot, args: &ConvertLotArgs) -> Result<()> {
    require!(args.lot_id == lot.lot_id, LiquidityError::LotMismatch);
    require!(
        lot.kind != LotKind::ForcedLiquidation,
        LiquidityError::LotNotConvertible
    );
    require!(
        args.liquidation_event != Pubkey::default()
            && args.target_proceeds > 0
            && args.quantity > 0
            && args.quantity >= lot.quantity_sold,
        LiquidityError::InvalidAuctionParams
    );
    Ok(())
}

/// Turns an uncovered-loss or voluntary lot into a liquidation lot when a
/// liquidation takes the trader over. Vega only; Vega adjusts the locked
/// collateral in the same instruction. The opening time and the curve
/// snapshot are kept, so the discount ramp does not restart; the voluntary
/// limit price and expiry are dropped, as a liquidation sells regardless.
///
/// Checks, in order: interface version (10005); Vega's caller (10004);
/// the program-wide pause (10006); lot id
/// (10058); not already a liquidation lot (10067); a liquidation event, a
/// non-zero target and a non-zero quantity no smaller than what is already
/// sold (10057).
pub fn convert_lot_handler(ctx: Context<ConvertLot>, args: ConvertLotArgs) -> Result<()> {
    let a = ctx.accounts;
    // Version first: a caller built for another interface may lay out its
    // accounts differently, so nothing else it passed is read.
    require!(
        args.interface_version == a.config.interface_version,
        LiquidityError::InterfaceVersionMismatch
    );
    require_vega_caller(&a.config, &a.vega_caller.to_account_info())?;
    // Only this program's global pause is checked here, not the auction
    // pause or flag: those stop new sales, but a liquidation must still be
    // able to take over a running lot. Vega's pauses and liquidation's own
    // switch are checked by the Vega instruction that calls this
    // (`take_over_collateral_lot`).
    a.config.require_not_globally_paused()?;
    check_convert(&a.collateral_lot, &args)?;

    let lot = &mut a.collateral_lot;
    lot.kind = LotKind::ForcedLiquidation;
    lot.liquidation_event = args.liquidation_event;
    lot.target_proceeds = args.target_proceeds;
    lot.quantity_locked = args.quantity;
    lot.min_price_6dec = 0;
    lot.expiry_ts = 0;

    emit!(LotConverted {
        lot: lot.key(),
        lot_id: lot.lot_id,
        liquidation_event: args.liquidation_event,
        target_proceeds: args.target_proceeds,
        quantity: args.quantity,
    });
    Ok(())
}
