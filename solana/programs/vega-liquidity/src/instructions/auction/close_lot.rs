use anchor_lang::prelude::*;

use crate::caller::require_vega_caller;
use crate::constants::{COLLATERAL_LOT_SEED, CONFIG_SEED};
use crate::errors::LiquidityError;
use crate::events::LotClosed;
use crate::state::{CollateralLot, LiquidityConfig, LotCloseReason, LotKind};

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug)]
pub struct CloseLotArgs {
    pub interface_version: u16,
    pub lot_id: u64,
    pub reason: LotCloseReason,
    /// Whether Vega still holds part of this lot's proceeds locked for a
    /// repayment it could not make yet. Vega keeps that ledger; the lot stays
    /// open, and its collateral locked, until the proceeds are applied (a
    /// liquidation lot's purchase while the liquidation repayment path is
    /// closed).
    pub proceeds_locked: bool,
}

#[derive(Accounts)]
pub struct CloseLot<'info> {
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
        close = rent_payer,
        seeds = [
                COLLATERAL_LOT_SEED,
                collateral_lot.trader_account.as_ref(),
                collateral_lot.collateral_mint.as_ref(),
            ],
        bump = collateral_lot.bump,
    )]
    pub collateral_lot: Box<Account<'info, CollateralLot>>,

    /// CHECK: receives the lot's rent; must be the payer recorded at opening.
    #[account(
        mut,
        address = collateral_lot.rent_payer @ LiquidityError::LotMismatch,
    )]
    pub rent_payer: UncheckedAccount<'info>,
}

/// Whether `reason` may close `lot` in its current state. `Completed` needs
/// the quantity sold or the target raised, or, for a forced lot that has
/// sold something, Vega's word that what it sold for is paid (a deposit can
/// pay part of a loss or a loan, so the last purchase may clear it before
/// the target is raised; this program cannot see the loss or the loan). The
/// owner cancels only a voluntary lot; a cleared trigger or an unfillable lot
/// ends either forced kind; only a liquidation lot ends with its liquidation
/// or by expiring (the liquidation key's cancel, so a lot that cannot sell
/// never holds the liquidation).
pub(crate) fn check_close_reason(lot: &CollateralLot, reason: LotCloseReason) -> Result<()> {
    let ok = match reason {
        LotCloseReason::Completed => {
            lot.quantity_sold == lot.quantity_locked
                || (lot.has_target() && lot.proceeds_total >= lot.target_proceeds)
                || (lot.kind != LotKind::Voluntary && lot.quantity_sold > 0)
        }
        LotCloseReason::CancelledByOwner => lot.kind == LotKind::Voluntary,
        LotCloseReason::TriggerCleared | LotCloseReason::Unfillable => {
            matches!(
                lot.kind,
                LotKind::ForcedUncoveredLoss | LotKind::ForcedLiquidation
            )
        }
        LotCloseReason::LiquidationEnded | LotCloseReason::Expired => {
            lot.kind == LotKind::ForcedLiquidation
        }
    };
    require!(ok, LiquidityError::InvalidAuctionParams);
    Ok(())
}

/// Closes a lot and returns its rent to `rent_payer`. Vega only; Vega
/// unlocks the unsold collateral in the same instruction. Not pause-gated:
/// closing only releases collateral, so a pause never traps it in a lot.
///
/// The rent payer is an account constraint, so it is checked first
/// (10058). Then, in order: interface version (10005); Vega's caller
/// (10004); lot id (10058); proceeds not locked (10066); the reason fits the
/// lot (10057).
pub fn close_lot_handler(ctx: Context<CloseLot>, args: CloseLotArgs) -> Result<()> {
    let a = ctx.accounts;
    // Version first: a caller built for another interface may lay out its
    // accounts differently, so nothing else it passed is read.
    require!(
        args.interface_version == a.config.interface_version,
        LiquidityError::InterfaceVersionMismatch
    );
    require_vega_caller(&a.config, &a.vega_caller.to_account_info())?;
    let lot = &a.collateral_lot;
    require!(args.lot_id == lot.lot_id, LiquidityError::LotMismatch);
    require!(!args.proceeds_locked, LiquidityError::ProceedsLocked);
    check_close_reason(lot, args.reason)?;

    emit!(LotClosed {
        lot: lot.key(),
        trader_account: lot.trader_account,
        mint: lot.collateral_mint,
        lot_id: lot.lot_id,
        reason: args.reason,
        quantity_sold: lot.quantity_sold,
        proceeds_total: lot.proceeds_total,
    });
    Ok(())
}
