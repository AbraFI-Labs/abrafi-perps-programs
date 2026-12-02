use anchor_lang::prelude::*;

use crate::auction_math::{cost_atoms, curve_start, discount_bps, need_quantity, unit_price_6dec};
use crate::caller::require_vega_caller;
use crate::constants::{COLLATERAL_LOT_SEED, CONFIG_SEED, MAX_PRICE_6DEC};
use crate::errors::LiquidityError;
use crate::events::LotFilled;
use crate::state::{CollateralLot, LiquidityConfig};

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug)]
pub struct FillLotArgs {
    pub interface_version: u16,
    /// The lot id the buyer saw, so a fill meant for one lot cannot land on
    /// a later lot at the same address.
    pub lot_id: u64,
    /// Collateral atoms bought.
    pub quantity: u64,
    /// The raw oracle price Vega read (USD per whole token, 6 decimals).
    /// Vega owns the feed binding and its staleness and confidence checks;
    /// this program re-derives the discounted price from it.
    pub oracle_price_6dec: u64,
    /// The oracle's publish time, recorded in the event.
    pub oracle_ts: i64,
    /// The wallet buying, as Vega authenticated it.
    pub buyer: Pubkey,
    /// USDaf atoms the buyer pays; must equal the lot's cost for `quantity`.
    pub payment: u64,
    /// When buyers could last come back on Vega's side (unix seconds, 0 =
    /// never): the later of the end of Vega's last global pause and the
    /// recorded end of a settlement-rate stretch that blocked this lot's
    /// buyers (or the purchase time while such a stretch is recorded and
    /// its end is not). Vega computes it; this program does not check its
    /// parts. The curve restarts there (`curve_start`): time nobody could
    /// buy does not deepen the discount. A value after the cluster clock is
    /// clamped to it.
    pub vega_unpaused_ts: i64,
}

#[derive(Accounts)]
pub struct FillLot<'info> {
    #[account(
        seeds = [CONFIG_SEED],
        bump = config.bump,
    )]
    pub config: Box<Account<'info, LiquidityConfig>>,

    /// CHECK: must sign and be Vega's caller PDA; checked by
    /// `caller::require_vega_caller`.
    pub vega_caller: UncheckedAccount<'info>,

    /// The lot, at its canonical address. It prices from its own snapshot
    /// (curve, haircut, decimals copied at opening), so no auction market is
    /// passed: a disabled or changed market never affects a running lot.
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

/// A fill that passed every price and quantity rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FillQuote {
    pub discount_bps: u16,
    pub unit_price_6dec: u64,
}

/// Lot identity, amount, a buyer and voluntary expiry.
pub(crate) fn check_fill_lot(lot: &CollateralLot, args: &FillLotArgs, now: i64) -> Result<()> {
    require!(args.lot_id == lot.lot_id, LiquidityError::LotMismatch);
    require!(args.quantity > 0, LiquidityError::InvalidAuctionParams);
    require!(
        args.buyer != Pubkey::default(),
        LiquidityError::InvalidAuctionParams
    );
    require!(
        lot.expiry_ts == 0 || now < lot.expiry_ts,
        LiquidityError::LotExpired
    );
    Ok(())
}

/// Prices the fill from the lot's own snapshot and the oracle value, and
/// checks the quantity rules. The discount runs from `curve_start`: the
/// lot's opening, or later when this program's auctions
/// (`auctions_resumed_ts`) or Vega's buyers (`args.vega_unpaused_ts`: its
/// global pause or a settlement-rate block) came back inside the lot's
/// life.
///
/// Checks, in order: `quantity` within what is left (10061); oracle price in
/// range (10037); `payment` equals the cost of `quantity` at the current
/// discount (10060); for a target lot, the target not yet raised and
/// `quantity` no more than what raises the rest of it (10061); the voluntary
/// limit price (10063). There is no minimum fill: any whole raw unit may be
/// bought, and its cost rounds up, so splitting a purchase into small fills
/// only costs the buyer more. Whether to buy dust is the keeper's policy.
pub(crate) fn price_fill(
    lot: &CollateralLot,
    args: &FillLotArgs,
    auctions_resumed_ts: i64,
    now: i64,
) -> Result<FillQuote> {
    // Before pricing, so an impossible quantity is named as such rather than
    // overflowing the cost.
    let remaining = lot.remaining()?;
    require!(
        args.quantity <= remaining,
        LiquidityError::LotQuantityExceeded
    );
    require!(
        args.oracle_price_6dec > 0 && args.oracle_price_6dec <= MAX_PRICE_6DEC,
        LiquidityError::InvalidPrice
    );
    let start = curve_start(
        lot.opened_ts,
        auctions_resumed_ts,
        args.vega_unpaused_ts,
        now,
    );
    let d = discount_bps(
        start,
        now,
        lot.max_discount_bps,
        lot.ramp_secs,
        lot.haircut_bps,
    );
    let unit = unit_price_6dec(args.oracle_price_6dec, d)?;
    let cost = cost_atoms(args.quantity, unit, lot.collateral_decimals)?;
    require!(args.payment == cost, LiquidityError::PriceMismatch);

    // A target lot sells only what raises the rest of its target at this
    // price.
    if lot.has_target() {
        require!(
            lot.proceeds_total < lot.target_proceeds,
            LiquidityError::LotQuantityExceeded
        );
        let need = need_quantity(
            lot.target_proceeds - lot.proceeds_total,
            remaining,
            unit,
            lot.collateral_decimals,
        )?;
        require!(args.quantity <= need, LiquidityError::LotQuantityExceeded);
    }
    require!(
        lot.min_price_6dec == 0 || unit >= lot.min_price_6dec,
        LiquidityError::BelowLimitPrice
    );
    Ok(FillQuote {
        discount_bps: d,
        unit_price_6dec: unit,
    })
}

/// Records a sale of `quantity` atoms from the lot for `payment` USDaf.
/// Vega only, in the same instruction as its two transfers (collateral to
/// the buyer, USDaf into its vault), so the exchange is atomic; this program
/// moves no tokens and validates the arithmetic against its own snapshot.
///
/// Checks, in order: interface version (10005); Vega's caller (10004);
/// global pause, auction pause, auction flag (10006, 10055, 10054); lot id
/// (10058); `quantity > 0` and a buyer (10057); voluntary expiry (10059);
/// then `price_fill`. Any buyer may buy; Vega refuses blocked buyers before
/// it calls here.
pub fn fill_lot_handler(ctx: Context<FillLot>, args: FillLotArgs) -> Result<()> {
    let a = ctx.accounts;
    // Version first: a caller built for another interface may lay out its
    // accounts differently, so nothing else it passed is read.
    require!(
        args.interface_version == a.config.interface_version,
        LiquidityError::InterfaceVersionMismatch
    );
    require_vega_caller(&a.config, &a.vega_caller.to_account_info())?;
    a.config.require_auction_open()?;
    let now = Clock::get()?.unix_timestamp;
    check_fill_lot(&a.collateral_lot, &args, now)?;

    let quote = price_fill(&a.collateral_lot, &args, a.config.auctions_resumed_ts, now)?;

    let lot = &mut a.collateral_lot;
    lot.record_fill(args.quantity, args.payment)?;

    emit!(LotFilled {
        lot: lot.key(),
        buyer: args.buyer,
        quantity: args.quantity,
        payment: args.payment,
        unit_price: quote.unit_price_6dec,
        discount_bps: quote.discount_bps,
        oracle_price: args.oracle_price_6dec,
        oracle_ts: args.oracle_ts,
        // No fee and no keeper reward are charged on a collateral sale.
        fee: 0,
        keeper_reward: 0,
        lot_id: lot.lot_id,
        trader_account: lot.trader_account,
        quantity_sold: lot.quantity_sold,
        proceeds_total: lot.proceeds_total,
        ts: now,
    });
    Ok(())
}
