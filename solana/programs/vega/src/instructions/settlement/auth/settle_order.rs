//! Signed-order settlement checks.
//!
//! This module deliberately contains no `Context` handler. It defines the
//! signed-order checks, the `AgentNonce` cancel watermark and the errors
//! that the pooled fill and `cancel_agent_orders_through` use.

use anchor_lang::prelude::*;
use solana_sha256_hasher::hash;

use crate::instructions::settlement::auth::order::{
    canonical_order_digest, is_trigger_type, SignedOrder, MARGIN_ISOLATED, SIDE_BUY, SIDE_SELL,
    TIF_FOK, TIF_GTC, TIF_IOC, TRIGGER_DIRECTION_ABOVE, TRIGGER_DIRECTION_BELOW,
    TRIGGER_SOURCE_INDEX, TRIGGER_SOURCE_LAST, TRIGGER_SOURCE_MARK,
};

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillRole {
    Maker,
    Taker,
}

/// Signed-order settlement errors. Append-only: codes 7400-7499.
#[error_code(offset = 7400)]
pub enum SignedOrderError {
    #[msg("reduce-only order would open, increase, or flip a position")]
    ReduceOnlyViolation,
    #[msg("post-only order was settled as taker")]
    PostOnlyTookLiquidity,
    #[msg("signed leverage exceeds the market maximum")]
    LeverageAboveMarketMax,
    #[msg("signed initial margin is below the market minimum")]
    MarginBelowMarketMin,
    #[msg("trigger condition not met")]
    TriggerNotCrossed,
    #[msg("last-trade trigger source is not on-chain verifiable")]
    TriggerSourceUnsupported,
    #[msg("trigger source is inconsistent with the bound oracle")]
    TriggerSourceMismatch,
    #[msg("trigger oracle price is stale")]
    TriggerOracleStale,
    #[msg("fill exceeds original signed size")]
    OverFill,
    /// Kept so the code is not reused; no longer raised, since an IOC now
    /// takes further fills up to its signed size.
    #[msg("order is terminal")]
    OrderTerminal,
    #[msg("FOK order must fill completely in its first settlement")]
    FokPartial,
    #[msg("order record does not match signed order")]
    OrderRecordMismatch,
    #[msg("OCO group was consumed by a sibling")]
    OcoAlreadyConsumed,
    #[msg("OCO group account is missing")]
    OcoAccountMissing,
    #[msg("OCO group account does not match signed order")]
    OcoGroupMismatch,
    #[msg("maker and taker must be different traders")]
    SelfMatch,
    #[msg("order nonce is at or below the cancel watermark")]
    NonceBelowWatermark,
    #[msg("market does not match signed order")]
    MarketMismatch,
    #[msg("fill price or size is zero or inconsistent")]
    FillInconsistent,
    #[msg("maker and taker must have opposite sides")]
    SidesNotOpposite,
    #[msg("fill violates signed limit price")]
    LimitPriceViolation,
    #[msg("invalid settlement policy version")]
    InvalidSettlementVersion,
    #[msg("cancel watermark must increase monotonically")]
    NonMonotonicWatermark,
    #[msg("arithmetic overflow")]
    ArithmeticOverflow,
    // Append only; preserve all existing codes.
    #[msg("fill prior filled size differs from the order's recorded filled size")]
    FillReplay,
    #[msg("signed order account index does not match the trader account")]
    AccountIndexMismatch,
    #[msg("a follower sub-account may only place reduce-only orders")]
    FollowerOrderNotReduceOnly,
    #[msg("IOC expiry is further from now than the market's IOC lifetime")]
    IocLifetimeTooLong,
    #[msg(
        "group fill has more legs than the program allows, or a group was sent to a pair-only path"
    )]
    TooManyGroupLegs,
}

#[account]
#[derive(Debug)]
pub struct AgentNonce {
    pub trader: Pubkey,
    pub agent: Pubkey,
    pub cancel_watermark: u64,
    pub bump: u8,
    pub reserved: [u8; 15],
}

impl AgentNonce {
    pub const LEN: usize = 8 + 32 + 32 + 8 + 1 + 15;
    pub fn initialized(&self) -> bool {
        self.trader != Pubkey::default()
    }
}

pub fn order_digest(order: &SignedOrder) -> Result<[u8; 32]> {
    let message = canonical_order_digest(order)?;
    Ok(hash(&message).to_bytes())
}

/// The `maker.trader != taker.trader` check below must stay: a self-fill nets
/// to zero economically, but each leg is applied independently, so both legs
/// would add margin and open interest while nothing is released.
pub fn assert_fill_pair(
    maker: &SignedOrder,
    taker: &SignedOrder,
    price: u64,
    size: u64,
) -> Result<()> {
    require!(price > 0 && size > 0, SignedOrderError::FillInconsistent);
    require!(maker.trader != taker.trader, SignedOrderError::SelfMatch);
    require!(maker.side != taker.side, SignedOrderError::SidesNotOpposite);
    require!(
        maker.market == taker.market,
        SignedOrderError::MarketMismatch
    );
    require!(
        size <= maker.size && size <= taker.size,
        SignedOrderError::OverFill
    );
    assert_limit_price(maker, price)?;
    assert_limit_price(taker, price)?;
    Ok(())
}

// Refuses a zero fill price. Every order fills at or below its signed price (buy) or at or
// above it (sell), refusing an unknown side: the limit of a limit-style order, the worst
// price of a market-type one.
pub fn assert_limit_price(order: &SignedOrder, fill_price: u64) -> Result<()> {
    require!(fill_price > 0, SignedOrderError::FillInconsistent);
    match order.side {
        SIDE_BUY => require!(
            fill_price <= order.limit_price,
            SignedOrderError::LimitPriceViolation
        ),
        SIDE_SELL => require!(
            fill_price >= order.limit_price,
            SignedOrderError::LimitPriceViolation
        ),
        _ => return err!(SignedOrderError::FillInconsistent),
    }
    Ok(())
}

/// Returns the conservative initial-margin requirement in bps.
pub fn effective_initial_margin_bps(
    order: &SignedOrder,
    market_max_leverage: u32,
    market_initial_margin_bps: u16,
) -> Result<u16> {
    require!(
        (10_000..=1_000_000).contains(&market_max_leverage),
        SignedOrderError::LeverageAboveMarketMax
    );
    require!(
        market_initial_margin_bps > 0 && market_initial_margin_bps <= 10000,
        SignedOrderError::MarginBelowMarketMin
    );
    require!(
        order.margin_mode <= MARGIN_ISOLATED,
        SignedOrderError::FillInconsistent
    );
    let signed_bps: u32 = if order.leverage_bps == 0 {
        require!(
            order.margin_mode == MARGIN_ISOLATED
                && (100..=10000).contains(&order.initial_margin_bps),
            SignedOrderError::FillInconsistent
        );
        require!(
            u64::from(order.initial_margin_bps) * u64::from(market_max_leverage) >= 100_000_000,
            SignedOrderError::LeverageAboveMarketMax
        );
        order.initial_margin_bps
    } else {
        require!(
            order.initial_margin_bps == 0 && (10_000..=1_000_000).contains(&order.leverage_bps),
            SignedOrderError::FillInconsistent
        );
        require!(
            order.leverage_bps <= market_max_leverage,
            SignedOrderError::LeverageAboveMarketMax
        );
        // ceil(10000*10000 / leverage_bps)
        100_000_000u32
            .checked_add(order.leverage_bps - 1)
            .ok_or(SignedOrderError::ArithmeticOverflow)?
            / order.leverage_bps
    };
    require!(
        signed_bps >= u32::from(market_initial_margin_bps),
        SignedOrderError::MarginBelowMarketMin
    );
    u16::try_from(signed_bps).map_err(|_| error!(SignedOrderError::ArithmeticOverflow))
}

pub fn assert_post_only_role(post_only: bool, role: FillRole) -> Result<()> {
    require!(
        !(post_only && role == FillRole::Taker),
        SignedOrderError::PostOnlyTookLiquidity
    );
    Ok(())
}

/// Enforces source identity, staleness and signed inclusive crossing direction.
pub fn assert_trigger_crossed(
    order: &SignedOrder,
    bound_source: u8,
    oracle_price: u64,
    oracle_publish_ts: i64,
    now_ts: i64,
) -> Result<()> {
    if !is_trigger_type(order.otype) {
        return Ok(());
    }
    require!(
        order.trigger_source != TRIGGER_SOURCE_LAST,
        SignedOrderError::TriggerSourceUnsupported
    );
    require!(
        matches!(
            order.trigger_source,
            TRIGGER_SOURCE_MARK | TRIGGER_SOURCE_INDEX
        ),
        SignedOrderError::TriggerSourceUnsupported
    );
    require!(
        order.trigger_source == bound_source,
        SignedOrderError::TriggerSourceMismatch
    );
    require!(
        oracle_price > 0 && oracle_publish_ts <= now_ts,
        SignedOrderError::TriggerOracleStale
    );
    let age = now_ts
        .checked_sub(oracle_publish_ts)
        .ok_or(SignedOrderError::ArithmeticOverflow)?;
    require!(
        age <= i64::from(order.trigger_max_age_secs),
        SignedOrderError::TriggerOracleStale
    );
    let crossed = match order.trigger_direction {
        TRIGGER_DIRECTION_ABOVE => oracle_price >= order.trigger_price,
        TRIGGER_DIRECTION_BELOW => oracle_price <= order.trigger_price,
        _ => false,
    };
    require!(crossed, SignedOrderError::TriggerNotCrossed);
    Ok(())
}

// Returns the order's new cumulative filled size and whether it is now terminal. GTC and IOC
// accumulate fills up to the signed size: an IOC's matching event may need more makers than
// one transaction can carry, so its later pairs state the prior filled size like any order,
// and `assert_ioc_lifetime` bounds how long it can keep filling. FOK accepts only one fill of
// its full size.
pub fn tif_progress(
    tif: u8,
    original_size: u64,
    already_filled: u64,
    fill_size: u64,
) -> Result<(u64, bool)> {
    require!(
        original_size > 0 && fill_size > 0,
        SignedOrderError::FillInconsistent
    );
    let next = already_filled
        .checked_add(fill_size)
        .ok_or(SignedOrderError::ArithmeticOverflow)?;
    require!(next <= original_size, SignedOrderError::OverFill);
    match tif {
        TIF_GTC | TIF_IOC => Ok((next, next == original_size)),
        TIF_FOK => {
            require!(
                already_filled == 0 && fill_size == original_size,
                SignedOrderError::FokPartial
            );
            Ok((next, true))
        }
        _ => err!(SignedOrderError::FillInconsistent),
    }
}

/// The chain cannot see the sequencer's matching event, so an IOC that fills
/// across transactions is bounded in time instead: at every fill its signed
/// expiry must be at most `max_lifetime_secs` after now. An IOC therefore has
/// to be signed with a short life, and even a faulty settler cannot fill it
/// from liquidity that arrives long after it was matched. Other orders are
/// not bound by it.
pub fn assert_ioc_lifetime(order: &SignedOrder, now: i64, max_lifetime_secs: u32) -> Result<()> {
    if order.tif != TIF_IOC {
        return Ok(());
    }
    let latest = now
        .checked_add(i64::from(max_lifetime_secs))
        .ok_or(SignedOrderError::ArithmeticOverflow)?;
    require!(order.expiry <= latest, SignedOrderError::IocLifetimeTooLong);
    Ok(())
}

// Idempotent: an existing record keeps its cancel watermark, so re-initialising cannot
// revive cancelled nonces, and one bound to another trader or agent is refused.
pub fn initialize_nonce_state(
    state: &mut AgentNonce,
    trader: Pubkey,
    agent: Pubkey,
    bump: u8,
) -> Result<()> {
    if state.initialized() {
        require!(
            state.trader == trader && state.agent == agent,
            SignedOrderError::OrderRecordMismatch
        );
    } else {
        state.trader = trader;
        state.agent = agent;
        state.cancel_watermark = 0;
        state.bump = bump;
        state.reserved = [0; 15];
    }
    Ok(())
}

pub fn advance_cancel_watermark(state: &mut AgentNonce, next: u64) -> Result<()> {
    require!(
        next > state.cancel_watermark,
        SignedOrderError::NonMonotonicWatermark
    );
    state.cancel_watermark = next;
    Ok(())
}

#[cfg(test)]
mod tests;
