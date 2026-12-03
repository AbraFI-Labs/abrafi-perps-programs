//! # vega-order — the signable order schema
//!
//! Self-contained module defining the order payload the delegated agent key
//! signs, plus strict *pure* validation and the canonical digest builder. The
//! tag `vega-order` is the first `|`-delimited token of the signed bytes, so no
//! other signed message of this program or its SDK can equal an order message.
//!
//! ## Canonical digest
//!
//! The agent signs the UTF-8 bytes of the pipe-joined string:
//!
//! ```text
//! vega-order|<market>|<side>|<otype>|<limit_price>|<trigger_price>
//!   |<trigger_source>|<trigger_direction>|<trigger_max_age_secs>|<size>
//!   |<tif>|<flags:reduce_only><post_only>|<margin_mode>|<leverage_bps>
//!   |<initial_margin_bps>|<client_order_id>|<parent_order_id>|<oco_group_id>
//!   |<trader_b58>|<account_index>|<agent_b58>|<nonce>|<expiry>
//! ```
//!
//! (one line; wrapped here for readability). All numeric fields are base-10
//! integers; enums are lowercase ASCII tokens (`buy`/`sell`,
//! `market`/`limit`/`stop-market`/`stop-limit`/`take-market`/`take-limit`,
//! `GTC`/`IOC`/`FOK`, `cross`/`isolated`); booleans are `0`/`1`; pubkeys use
//! the base58 `Display` form. `market` is validated to contain no `|` and no
//! control characters, so the encoding is injective (no delimiter injection).
//! Absent optional fields (`trigger_price` on non-trigger orders,
//! unused margin-sizing field, zero
//! `client_order_id`/`oco_group_id`) are canonicalized to `0` **and are
//! required to be zero by validation**, so there is exactly one valid byte
//! encoding per semantic order (digest determinism).
//!
//! ## Design notes
//!
//! * Everything here is pure (no accounts, no syscalls) so it unit-tests off-chain.
//! * Errors are a module-local `#[error_code]` enum (`OrderError`) so this file
//!   has zero coupling to `errors.rs` and can be integrated by only adding
//!   `pub mod order;` to `lib.rs`.
//! * Margin sizing: exactly ONE of `leverage_bps` (cross/isolated leverage,
//!   10_000 = 1x) or `initial_margin_bps` (isolated margin as bps of notional)
//!   must be non-zero. Bounds: leverage 1x..=100x; initial margin 100..=10_000 bps.

use anchor_lang::prelude::*;

// ─────────────────────────────────────────────────────────────────────────────
// Constants / enum wire values
// ─────────────────────────────────────────────────────────────────────────────

/// Tag — first token of every signed order message.
pub const ORDER_PREFIX: &str = "vega-order";

pub const SIDE_BUY: u8 = 0;
pub const SIDE_SELL: u8 = 1;

pub const OTYPE_MARKET: u8 = 0;
pub const OTYPE_LIMIT: u8 = 1;
pub const OTYPE_STOP_MARKET: u8 = 2;
pub const OTYPE_STOP_LIMIT: u8 = 3;
pub const OTYPE_TAKE_MARKET: u8 = 4;
pub const OTYPE_TAKE_LIMIT: u8 = 5;

pub const TIF_GTC: u8 = 0;
pub const TIF_IOC: u8 = 1;
pub const TIF_FOK: u8 = 2;

pub const MARGIN_CROSS: u8 = 0;
pub const MARGIN_ISOLATED: u8 = 1;

pub const TRIGGER_SOURCE_NONE: u8 = 0;
pub const TRIGGER_SOURCE_MARK: u8 = 1;
pub const TRIGGER_SOURCE_INDEX: u8 = 2;
pub const TRIGGER_SOURCE_LAST: u8 = 3;

pub const TRIGGER_DIRECTION_NONE: u8 = 0;
pub const TRIGGER_DIRECTION_ABOVE: u8 = 1;
pub const TRIGGER_DIRECTION_BELOW: u8 = 2;

/// A trigger may never rely on a price older than five minutes. Individual
/// markets can enforce a tighter bound during settlement.
pub const MAX_TRIGGER_AGE_SECS: u16 = 300;

/// Leverage bounds (bps, 10_000 = 1x). 100x max.
pub const MIN_LEVERAGE_BPS: u32 = 10_000;
pub const MAX_LEVERAGE_BPS: u32 = 1_000_000;
/// Initial-margin bounds (bps of notional). 1% .. 100%.
pub const MIN_INITIAL_MARGIN_BPS: u32 = 100;
pub const MAX_INITIAL_MARGIN_BPS: u32 = 10_000;
/// Market symbol length bound (matches PerpMarket.name sizing elsewhere).
pub const MAX_MARKET_LEN: usize = 32;

// ─────────────────────────────────────────────────────────────────────────────
// Errors (codes 7300-7399; see the range table in `errors.rs`)
// ─────────────────────────────────────────────────────────────────────────────
/// Signed-order validation errors. Append-only: codes 7300-7399.
#[error_code(offset = 7300)]
pub enum OrderError {
    #[msg("invalid side")]
    InvalidSide,
    #[msg("invalid order type")]
    InvalidOrderType,
    #[msg("invalid time-in-force")]
    InvalidTimeInForce,
    #[msg("invalid margin mode")]
    InvalidMarginMode,
    #[msg("market symbol empty, too long, or contains forbidden characters")]
    InvalidMarketSymbol,
    #[msg("size must be > 0")]
    ZeroSize,
    #[msg("limit price must be > 0 for limit-style orders")]
    MissingLimitPrice,
    /// Kept so the code is not reused; no longer raised, since a market-type
    /// order now signs a worst price.
    #[msg("limit price must be 0 for pure market orders")]
    UnexpectedLimitPrice,
    #[msg("trigger price must be > 0 for stop/take orders")]
    MissingTriggerPrice,
    #[msg("trigger price must be 0 for non-trigger orders")]
    UnexpectedTriggerPrice,
    #[msg("trigger direction inconsistent with side/type (stop-buy needs trigger>=ref, etc.)")]
    TriggerDirectionInvalid,
    #[msg("invalid or missing trigger source")]
    InvalidTriggerSource,
    #[msg("invalid or missing trigger direction")]
    InvalidTriggerDirection,
    #[msg("trigger max age must be 1..=300 seconds")]
    InvalidTriggerMaxAge,
    #[msg("non-trigger order carries trigger-only fields")]
    UnexpectedTriggerFields,
    #[msg("post-only is only valid on resting limit-style orders with TIF=GTC")]
    PostOnlyInvalid,
    #[msg("reduce-only and post-only cannot be combined")]
    ReducePostConflict,
    #[msg("market orders cannot be post-only")]
    PostOnlyOnMarket,
    #[msg("exactly one of leverage_bps / initial_margin_bps must be set")]
    MarginSizingConflict,
    #[msg("leverage_bps out of bounds (1x..=100x)")]
    LeverageOutOfBounds,
    #[msg("initial_margin_bps out of bounds (100..=10000)")]
    InitialMarginOutOfBounds,
    #[msg("initial_margin_bps sizing requires isolated margin mode")]
    InitialMarginRequiresIsolated,
    #[msg("order expired (expiry <= now)")]
    OrderExpired,
    #[msg("expiry must be > 0")]
    MissingExpiry,
    #[msg("nonce must be > 0")]
    ZeroNonce,
    #[msg("notional overflow (size * price)")]
    NotionalOverflow,
    #[msg("OCO group requires a non-zero client_order_id")]
    OcoRequiresClientId,
    #[msg("client_order_id must be non-zero")]
    MissingClientOrderId,
    #[msg("a market, stop-market or take-market order must carry a worst price")]
    MissingWorstPrice,
}

// ─────────────────────────────────────────────────────────────────────────────
// Payload
// ─────────────────────────────────────────────────────────────────────────────

/// The signable order the sequencer carries for each side of a fill. Field
/// order here == digest field order.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct SignedOrder {
    /// Market symbol, e.g. "SOL-PERP". No `|`, no control chars, 1..=32 bytes.
    pub market: String,
    pub side: u8,  // SIDE_*
    pub otype: u8, // OTYPE_*
    /// Limit price (6-dec). For market, stop-market and take-market orders it
    /// is the worst acceptable fill price. Always > 0.
    pub limit_price: u64,
    /// Trigger price (6-dec). MUST be 0 for market/limit; > 0 for stop/take.
    pub trigger_price: u64,
    /// Explicit source used to evaluate a trigger. NONE for non-trigger orders.
    pub trigger_source: u8,
    /// Explicit inclusive crossing direction. NONE for non-trigger orders.
    pub trigger_direction: u8,
    /// Maximum accepted source-price age in seconds. Zero for non-triggers.
    pub trigger_max_age_secs: u16,
    /// Base size (6-dec). > 0.
    pub size: u64,
    pub tif: u8, // TIF_*
    pub reduce_only: bool,
    pub post_only: bool,
    pub margin_mode: u8, // MARGIN_*
    /// Leverage in bps (10_000 = 1x). Exactly one of this / initial_margin_bps
    /// is non-zero.
    pub leverage_bps: u32,
    /// Isolated initial margin as bps of notional. See leverage_bps.
    pub initial_margin_bps: u32,
    /// Client-assigned id (0 = none). Required non-zero when in an OCO group.
    pub client_order_id: u64,
    /// Parent order/position id for attached TP/SL; zero for standalone orders.
    pub parent_order_id: u64,
    /// One-cancels-other group id (0 = not in a group).
    pub oco_group_id: u64,
    pub trader: Pubkey,
    /// The trader account's index under `trader` (`["trader", trader, index]`).
    pub account_index: u16,
    pub agent: Pubkey,
    /// Strictly-increasing per-agent replay nonce. > 0.
    pub nonce: u64,
    /// Unix-seconds expiry. > 0 and > now at validation time.
    pub expiry: i64,
}

// ─────────────────────────────────────────────────────────────────────────────
// Enum token mapping (strict: unknown discriminants are rejected)
// ─────────────────────────────────────────────────────────────────────────────

pub fn side_str(side: u8) -> Result<&'static str> {
    match side {
        SIDE_BUY => Ok("buy"),
        SIDE_SELL => Ok("sell"),
        _ => err!(OrderError::InvalidSide),
    }
}

pub fn otype_str(otype: u8) -> Result<&'static str> {
    match otype {
        OTYPE_MARKET => Ok("market"),
        OTYPE_LIMIT => Ok("limit"),
        OTYPE_STOP_MARKET => Ok("stop-market"),
        OTYPE_STOP_LIMIT => Ok("stop-limit"),
        OTYPE_TAKE_MARKET => Ok("take-market"),
        OTYPE_TAKE_LIMIT => Ok("take-limit"),
        _ => err!(OrderError::InvalidOrderType),
    }
}

pub fn tif_str(tif: u8) -> Result<&'static str> {
    match tif {
        TIF_GTC => Ok("GTC"),
        TIF_IOC => Ok("IOC"),
        TIF_FOK => Ok("FOK"),
        _ => err!(OrderError::InvalidTimeInForce),
    }
}

pub fn margin_mode_str(mode: u8) -> Result<&'static str> {
    match mode {
        MARGIN_CROSS => Ok("cross"),
        MARGIN_ISOLATED => Ok("isolated"),
        _ => err!(OrderError::InvalidMarginMode),
    }
}

pub fn trigger_source_str(source: u8) -> Result<&'static str> {
    match source {
        TRIGGER_SOURCE_NONE => Ok("none"),
        TRIGGER_SOURCE_MARK => Ok("mark"),
        TRIGGER_SOURCE_INDEX => Ok("index"),
        TRIGGER_SOURCE_LAST => Ok("last"),
        _ => err!(OrderError::InvalidTriggerSource),
    }
}

pub fn trigger_direction_str(direction: u8) -> Result<&'static str> {
    match direction {
        TRIGGER_DIRECTION_NONE => Ok("none"),
        TRIGGER_DIRECTION_ABOVE => Ok("above"),
        TRIGGER_DIRECTION_BELOW => Ok("below"),
        _ => err!(OrderError::InvalidTriggerDirection),
    }
}

/// Order-type classification helpers.
pub fn is_trigger_type(otype: u8) -> bool {
    matches!(
        otype,
        OTYPE_STOP_MARKET | OTYPE_STOP_LIMIT | OTYPE_TAKE_MARKET | OTYPE_TAKE_LIMIT
    )
}

pub fn is_market_execution(otype: u8) -> bool {
    matches!(otype, OTYPE_MARKET | OTYPE_STOP_MARKET | OTYPE_TAKE_MARKET)
}

pub fn is_limit_execution(otype: u8) -> bool {
    matches!(otype, OTYPE_LIMIT | OTYPE_STOP_LIMIT | OTYPE_TAKE_LIMIT)
}

fn is_stop(otype: u8) -> bool {
    matches!(otype, OTYPE_STOP_MARKET | OTYPE_STOP_LIMIT)
}

fn is_take(otype: u8) -> bool {
    matches!(otype, OTYPE_TAKE_MARKET | OTYPE_TAKE_LIMIT)
}

// ─────────────────────────────────────────────────────────────────────────────
// Pure validation
// ─────────────────────────────────────────────────────────────────────────────

/// Validate the market symbol used in the digest: non-empty, bounded, and free
/// of the `|` delimiter and any ASCII control / non-ASCII bytes. This makes the
/// pipe-joined canonical encoding injective (delimiter-injection proof).
pub fn validate_market_symbol(market: &str) -> Result<()> {
    let bytes = market.as_bytes();
    require!(
        !bytes.is_empty() && bytes.len() <= MAX_MARKET_LEN,
        OrderError::InvalidMarketSymbol
    );
    for &b in bytes {
        // printable ASCII only, excluding '|'
        require!(
            (0x20..=0x7e).contains(&b) && b != b'|',
            OrderError::InvalidMarketSymbol
        );
    }
    Ok(())
}

/// Full structural + semantic validation of a signed order. Pure; `now_ts` is the
/// caller-supplied clock (Clock sysvar on-chain, wall clock in the sequencer).
///
/// Trigger-direction rule (`ref_price` = mark/oracle price at placement, 6-dec):
/// a **stop** activates when price moves AGAINST the resting side crossing the
/// trigger, a **take** when it moves in favor. Concretely:
///   stop-buy  → trigger >  ref   |  stop-sell → trigger <  ref
///   take-buy  → trigger <  ref   |  take-sell → trigger >  ref
/// Pass `ref_price = 0` to skip the direction check (e.g. re-validation at
/// settlement where the placement-time reference is no longer known).
pub fn validate_order(o: &SignedOrder, now_ts: i64, ref_price: u64) -> Result<()> {
    // enums first — every subsequent rule may assume they're in range
    side_str(o.side)?;
    otype_str(o.otype)?;
    tif_str(o.tif)?;
    margin_mode_str(o.margin_mode)?;
    trigger_source_str(o.trigger_source)?;
    trigger_direction_str(o.trigger_direction)?;
    validate_market_symbol(&o.market)?;

    // size / identity / replay basics
    require!(o.size > 0, OrderError::ZeroSize);
    require!(o.nonce > 0, OrderError::ZeroNonce);
    require!(o.client_order_id > 0, OrderError::MissingClientOrderId);
    require!(o.expiry > 0, OrderError::MissingExpiry);
    require!(now_ts < o.expiry, OrderError::OrderExpired);

    // price shape per order type (canonical: unused prices are exactly 0)
    // A market-type order carries its worst acceptable price in `limit_price`:
    // without a signed bound the settler could fill it at any price inside the
    // oracle band. Older market orders signed with 0 stop verifying here.
    if is_limit_execution(o.otype) {
        require!(o.limit_price > 0, OrderError::MissingLimitPrice);
    } else {
        require!(o.limit_price > 0, OrderError::MissingWorstPrice);
    }
    if is_trigger_type(o.otype) {
        require!(o.trigger_price > 0, OrderError::MissingTriggerPrice);
        require!(
            o.trigger_source != TRIGGER_SOURCE_NONE,
            OrderError::InvalidTriggerSource
        );
        require!(
            o.trigger_direction != TRIGGER_DIRECTION_NONE,
            OrderError::InvalidTriggerDirection
        );
        require!(
            (1..=MAX_TRIGGER_AGE_SECS).contains(&o.trigger_max_age_secs),
            OrderError::InvalidTriggerMaxAge
        );
    } else {
        require!(o.trigger_price == 0, OrderError::UnexpectedTriggerPrice);
        require!(
            o.trigger_source == TRIGGER_SOURCE_NONE
                && o.trigger_direction == TRIGGER_DIRECTION_NONE
                && o.trigger_max_age_secs == 0
                && o.parent_order_id == 0,
            OrderError::UnexpectedTriggerFields
        );
    }

    // trigger direction vs reference price (skipped when ref_price == 0)
    if is_trigger_type(o.otype) && ref_price > 0 {
        let expected_direction = match (is_stop(o.otype), o.side) {
            (true, SIDE_BUY) | (false, SIDE_SELL) => TRIGGER_DIRECTION_ABOVE,
            (true, SIDE_SELL) | (false, SIDE_BUY) => TRIGGER_DIRECTION_BELOW,
            _ => return err!(OrderError::InvalidSide),
        };
        require!(
            o.trigger_direction == expected_direction,
            OrderError::TriggerDirectionInvalid
        );
        let crossed_from_reference = match o.trigger_direction {
            TRIGGER_DIRECTION_ABOVE => o.trigger_price > ref_price,
            TRIGGER_DIRECTION_BELOW => o.trigger_price < ref_price,
            _ => false,
        };
        require!(crossed_from_reference, OrderError::TriggerDirectionInvalid);
        let _ = is_take(o.otype); // classification symmetry (stop == !take)
    }

    // flag combinations
    require!(
        !(o.reduce_only && o.post_only),
        OrderError::ReducePostConflict
    );
    if o.post_only {
        // post-only can never take liquidity: limit-style execution + GTC only
        require!(!is_market_execution(o.otype), OrderError::PostOnlyOnMarket);
        require!(o.tif == TIF_GTC, OrderError::PostOnlyInvalid);
    }

    // margin sizing: exactly one of leverage_bps / initial_margin_bps
    match (o.leverage_bps, o.initial_margin_bps) {
        (0, 0) => return err!(OrderError::MarginSizingConflict),
        (l, 0) => {
            require!(
                (MIN_LEVERAGE_BPS..=MAX_LEVERAGE_BPS).contains(&l),
                OrderError::LeverageOutOfBounds
            );
        }
        (0, m) => {
            require!(
                o.margin_mode == MARGIN_ISOLATED,
                OrderError::InitialMarginRequiresIsolated
            );
            require!(
                (MIN_INITIAL_MARGIN_BPS..=MAX_INITIAL_MARGIN_BPS).contains(&m),
                OrderError::InitialMarginOutOfBounds
            );
        }
        (_, _) => return err!(OrderError::MarginSizingConflict),
    }

    // OCO: membership requires a client id for the sibling-cancel bookkeeping
    if o.oco_group_id != 0 {
        require!(o.client_order_id != 0, OrderError::OcoRequiresClientId);
    }

    // notional must not overflow u64 at the worst executable price, which
    // every order type now signs in `limit_price`
    let notional = (o.size as u128)
        .checked_mul(o.limit_price as u128)
        .ok_or(error!(OrderError::NotionalOverflow))?
        / 1_000_000u128;
    require!(notional <= u64::MAX as u128, OrderError::NotionalOverflow);

    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// Canonical digest
// ─────────────────────────────────────────────────────────────────────────────

/// Build the canonical signable message. MUST be preceded by
/// `validate_order` (or at minimum `validate_market_symbol` + enum checks) —
/// this function re-checks the enum ranges and the market symbol so it can
/// never emit an ambiguous encoding, but does not repeat semantic validation.
pub fn canonical_order_message(o: &SignedOrder) -> Result<Vec<u8>> {
    validate_market_symbol(&o.market)?;
    let s = [
        ORDER_PREFIX.to_string(),
        o.market.clone(),
        side_str(o.side)?.to_string(),
        otype_str(o.otype)?.to_string(),
        o.limit_price.to_string(),
        o.trigger_price.to_string(),
        trigger_source_str(o.trigger_source)?.to_string(),
        trigger_direction_str(o.trigger_direction)?.to_string(),
        o.trigger_max_age_secs.to_string(),
        o.size.to_string(),
        tif_str(o.tif)?.to_string(),
        format!("{}{}", u8::from(o.reduce_only), u8::from(o.post_only)),
        margin_mode_str(o.margin_mode)?.to_string(),
        o.leverage_bps.to_string(),
        o.initial_margin_bps.to_string(),
        o.client_order_id.to_string(),
        o.parent_order_id.to_string(),
        o.oco_group_id.to_string(),
        o.trader.to_string(),
        o.account_index.to_string(),
        o.agent.to_string(),
        o.nonce.to_string(),
        o.expiry.to_string(),
    ]
    .join("|");
    Ok(s.into_bytes())
}

/// Fixed-width Ed25519 signing payload. Hashing the canonical message keeps the
/// two signature-precompile instructions small enough for a v0 settlement
/// transaction to fit Solana's 1,232-byte packet limit.
pub fn canonical_order_digest(o: &SignedOrder) -> Result<[u8; 32]> {
    let message = canonical_order_message(o)?;
    Ok(solana_sha256_hasher::hash(&message).to_bytes())
}

// ─────────────────────────────────────────────────────────────────────────────
// Tests
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests;
