//! The keeper-signed liquidation order that authorizes `liquidation_fill`.
//!
//! The settler submits every fill; the liquidation key signs, off chain,
//! how much of one event's position in one market may be closed in one
//! round and at what worst price. The key signs `SHA-256(preimage)`, a
//! 32-byte message like the maker order's digest, so the order costs one
//! 128-byte Ed25519 entry beside the maker's.
//!
//! The preimage is fixed at 275 bytes, every integer little-endian:
//!
//! | Offset | Bytes | Field |
//! |---|---|---|
//! | 0 | 23 | domain tag `b"vega-liquidation-order\0"` |
//! | 23 | 1 | message version (1) |
//! | 24 | 32 | Vega program ID |
//! | 56 | 32 | `vega_state` |
//! | 88 | 32 | cash pool |
//! | 120 | 32 | liquidation key |
//! | 152 | 32 | victim trader account |
//! | 184 | 32 | perp market |
//! | 216 | 8 | `event_seq` |
//! | 224 | 2 | `market_index` |
//! | 226 | 1 | `side` (0 = victim long, 1 = victim short) |
//! | 227 | 8 | `round_seq` |
//! | 235 | 8 | `round_started_ts` |
//! | 243 | 8 | `max_quantity` |
//! | 251 | 8 | `worst_price` |
//! | 259 | 8 | `expires_at` |
//! | 267 | 8 | `order_id` |
//!
//! The account keys come from the fill's validated accounts, never from the
//! wire, so a signature verifies only for the event, market and pool the
//! fill touches. The wire fields are checked against state one by one
//! before the signature, so a stale or misrouted order gets its own code.
use crate::errors::LiquidationError;
use crate::math::liquidation::VictimSide;
use anchor_lang::prelude::*;

/// Domain tag of the liquidation order. Distinct from every other signed
/// message of the program (`vega-funded-order\0`, `vega-order`), so neither
/// can verify as the other.
pub const LIQUIDATION_ORDER_DOMAIN: &[u8; 23] = b"vega-liquidation-order\0";
/// The only message version the program accepts.
pub const LIQUIDATION_ORDER_MESSAGE_VERSION: u8 = 1;
/// Length of the signed preimage.
pub const LIQUIDATION_ORDER_PREIMAGE_LEN: usize = 275;

/// The order's fields as the fill carries them (Borsh, 59 bytes).
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LiquidationOrderFields {
    pub event_seq: u64,
    pub market_index: u16,
    /// 0 = the victim is long (closes by selling into bids), 1 = short.
    pub side: u8,
    pub round_seq: u64,
    pub round_started_ts: i64,
    /// Base units this order may fill in total, across all its fills.
    pub max_quantity: u64,
    /// Price atoms: the lowest acceptable fill price for a long victim, the
    /// highest for a short one.
    pub worst_price: u64,
    /// Unix seconds; the order fills while `now < expires_at`.
    pub expires_at: i64,
    /// Above 0 and strictly increasing per (event, market).
    pub order_id: u64,
}

impl LiquidationOrderFields {
    pub const WIRE_LEN: usize = 8 + 2 + 1 + 8 + 8 + 8 + 8 + 8 + 8;
}

/// The account keys the preimage binds, all taken from validated accounts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiquidationOrderDomain {
    pub program_id: Pubkey,
    pub vega_state: Pubkey,
    pub pool: Pubkey,
    pub liquidation_key: Pubkey,
    pub victim_trader_account: Pubkey,
    pub perp_market: Pubkey,
}

/// The 275-byte preimage the liquidation key signs the hash of.
pub fn preimage(
    d: &LiquidationOrderDomain,
    f: &LiquidationOrderFields,
) -> [u8; LIQUIDATION_ORDER_PREIMAGE_LEN] {
    let mut out = [0u8; LIQUIDATION_ORDER_PREIMAGE_LEN];
    let mut at = 0usize;
    let mut put = |bytes: &[u8]| {
        out[at..at + bytes.len()].copy_from_slice(bytes);
        at += bytes.len();
    };
    put(LIQUIDATION_ORDER_DOMAIN);
    put(&[LIQUIDATION_ORDER_MESSAGE_VERSION]);
    for key in [
        &d.program_id,
        &d.vega_state,
        &d.pool,
        &d.liquidation_key,
        &d.victim_trader_account,
        &d.perp_market,
    ] {
        put(key.as_ref());
    }
    put(&f.event_seq.to_le_bytes());
    put(&f.market_index.to_le_bytes());
    put(&[f.side]);
    put(&f.round_seq.to_le_bytes());
    put(&f.round_started_ts.to_le_bytes());
    put(&f.max_quantity.to_le_bytes());
    put(&f.worst_price.to_le_bytes());
    put(&f.expires_at.to_le_bytes());
    put(&f.order_id.to_le_bytes());
    debug_assert_eq!(at, LIQUIDATION_ORDER_PREIMAGE_LEN);
    out
}

/// The 32-byte message of the order's Ed25519 entry: `SHA-256(preimage)`.
pub fn digest(d: &LiquidationOrderDomain, f: &LiquidationOrderFields) -> [u8; 32] {
    solana_sha256_hasher::hash(&preimage(d, f)).to_bytes()
}

/// The order names the trader's open event (`LiquidationOrderWrongEvent`),
/// the traded market and the event's side there
/// (`LiquidationOrderWrongMarket`). `event_side` is `None` when the event
/// has no entry for the market; the fill's own checks refuse it then
/// (`ExceedsRemaining`).
pub fn check_target(
    f: &LiquidationOrderFields,
    event_seq: u64,
    market_index: u16,
    event_side: Option<u8>,
) -> Result<()> {
    require!(
        f.event_seq == event_seq,
        LiquidationError::LiquidationOrderWrongEvent
    );
    require!(
        f.market_index == market_index && event_side.unwrap_or(f.side) == f.side,
        LiquidationError::LiquidationOrderWrongMarket
    );
    Ok(())
}

/// The order names the market's current round
/// (`LiquidationOrderWrongRound`) and has not expired
/// (`LiquidationOrderExpired`). The caller has checked the round is open.
pub fn check_round(
    f: &LiquidationOrderFields,
    round_seq: u64,
    round_started_ts: i64,
    now: i64,
) -> Result<()> {
    require!(
        f.round_seq == round_seq && f.round_started_ts == round_started_ts,
        LiquidationError::LiquidationOrderWrongRound
    );
    require!(
        now < f.expires_at,
        LiquidationError::LiquidationOrderExpired
    );
    Ok(())
}

/// The order's replay rule against the stored `(order_id, filled)` of the
/// event's market entry; returns the pair after a fill of `quantity`.
///
/// - `order_id` 0 or below the stored id: `LiquidationOrderSuperseded`.
/// - The stored id: `prior` must equal the stored filled size.
/// - A newer id: `prior` must be 0, and the pair restarts at it.
///
/// A wrong prior is `LiquidationOrderReplay`; `prior + quantity` above
/// `max_quantity` (or past `u64::MAX`) is `LiquidationOrderOverfill`.
pub fn apply_order_fill(
    stored: (u64, u64),
    f: &LiquidationOrderFields,
    prior: u64,
    quantity: u64,
) -> Result<(u64, u64)> {
    let (id, filled) = stored;
    require!(
        f.order_id != 0 && f.order_id >= id,
        LiquidationError::LiquidationOrderSuperseded
    );
    let expected = if f.order_id == id { filled } else { 0 };
    require!(prior == expected, LiquidationError::LiquidationOrderReplay);
    let after = prior
        .checked_add(quantity)
        .filter(|v| *v <= f.max_quantity)
        .ok_or_else(|| error!(LiquidationError::LiquidationOrderOverfill))?;
    Ok((f.order_id, after))
}

/// The keeper's worst price only tightens the chain's bound: a long
/// victim's close sells at `worst_price` or above, a short victim's buys at
/// `worst_price` or below (`LiquidationOrderPriceBound`).
pub fn check_worst_price(side: VictimSide, price: u64, worst_price: u64) -> Result<()> {
    let ok = match side {
        VictimSide::Long => price >= worst_price,
        VictimSide::Short => price <= worst_price,
    };
    require!(ok, LiquidationError::LiquidationOrderPriceBound);
    Ok(())
}

#[cfg(test)]
mod tests;
