use anchor_lang::prelude::*;

use crate::constants::CONFIG_SEED;
use crate::errors::LiquidityError;
use crate::events::FeatureFlagsChanged;
use crate::state::LiquidityConfig;

/// `None` leaves a flag unchanged.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, Default)]
pub struct FeatureFlagsArgs {
    pub borrow_enabled: Option<bool>,
    pub auction_enabled: Option<bool>,
    pub liquidation_use_enabled: Option<bool>,
    /// Repayment from settlement gains (`RepaySource::SettlementGain`).
    pub auto_repay_enabled: Option<bool>,
    /// New credit-line reservations.
    pub reserve_enabled: Option<bool>,
    /// Vega's reassessment of a line at settlement (read by Vega).
    pub settle_reassess_enabled: Option<bool>,
}

#[derive(Accounts)]
pub struct SetFeatureFlags<'info> {
    #[account(
        mut,
        seeds = [CONFIG_SEED],
        bump = config.bump,
    )]
    pub config: Account<'info, LiquidityConfig>,

    #[account(address = config.admin @ LiquidityError::Unauthorized)]
    pub admin: Signer<'info>,
}

pub fn set_feature_flags_handler(
    ctx: Context<SetFeatureFlags>,
    args: FeatureFlagsArgs,
) -> Result<()> {
    let config = &mut ctx.accounts.config;
    let previous_borrow_enabled = config.borrow_enabled;
    let previous_auction_enabled = config.auction_enabled;
    let previous_auto_repay_enabled = config.auto_repay_enabled;
    let previous_reserve_enabled = config.reserve_enabled;
    let previous_settle_reassess_enabled = config.settle_reassess_enabled;
    let previous_liquidation_use_enabled = config.liquidation_use_enabled;
    if let Some(v) = args.borrow_enabled {
        config.borrow_enabled = v;
    }
    if let Some(v) = args.auction_enabled {
        config.auction_enabled = v;
        // Auctions switched back on: purchases possible again from now.
        if v && !previous_auction_enabled {
            config.auctions_resumed_ts = Clock::get()?.unix_timestamp;
        }
    }
    if let Some(v) = args.liquidation_use_enabled {
        config.liquidation_use_enabled = v;
    }
    if let Some(v) = args.auto_repay_enabled {
        config.auto_repay_enabled = v;
    }
    if let Some(v) = args.reserve_enabled {
        config.reserve_enabled = v;
    }
    if let Some(v) = args.settle_reassess_enabled {
        config.settle_reassess_enabled = v;
    }
    emit!(FeatureFlagsChanged {
        borrow_enabled: config.borrow_enabled,
        auction_enabled: config.auction_enabled,
        liquidation_use_enabled: config.liquidation_use_enabled,
        previous_borrow_enabled,
        previous_auction_enabled,
        auto_repay_enabled: config.auto_repay_enabled,
        previous_auto_repay_enabled,
        reserve_enabled: config.reserve_enabled,
        previous_reserve_enabled,
        settle_reassess_enabled: config.settle_reassess_enabled,
        previous_settle_reassess_enabled,
        previous_liquidation_use_enabled,
        ts: Clock::get()?.unix_timestamp,
    });
    Ok(())
}
