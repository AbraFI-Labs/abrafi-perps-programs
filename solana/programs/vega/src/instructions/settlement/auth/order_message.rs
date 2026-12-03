//! The canonical signed-order message (`canonical_order_message`) and its
//! digest, written with direct byte stores instead of joining one `String` per
//! field. The bytes, and the first error on an invalid order, are the
//! canonical encoder's; the equality is tested in `tests`.
use crate::instructions::settlement::auth::order::{
    margin_mode_str, otype_str, side_str, tif_str, trigger_direction_str, trigger_source_str,
    validate_market_symbol, SignedOrder, ORDER_PREFIX,
};
use anchor_lang::prelude::*;

/// Shortest decimal of `v`, '-' first only if `negative` (= integer to_string).
#[inline(never)]
fn decimal(m: &mut Vec<u8>, negative: bool, mut v: u64) {
    let mut digits = [0u8; 20];
    let mut start = digits.len();
    for d in digits.iter_mut().rev() {
        *d = b'0' + (v % 10) as u8;
        v /= 10;
        start -= 1;
        if v == 0 {
            break;
        }
    }
    if negative {
        m.push(b'-');
    }
    if let Some(tail) = digits.get(start..) {
        m.extend_from_slice(tail);
    }
}

#[inline(never)]
fn field(m: &mut Vec<u8>, s: &str) {
    m.push(b'|');
    m.extend_from_slice(s.as_bytes());
}

#[inline(never)]
fn number(m: &mut Vec<u8>, v: u64) {
    m.push(b'|');
    decimal(m, false, v);
}

/// The exact canonical_order_message bytes. The fallible validators run in
/// the original array-construction order, so the first error is the
/// original's; on success every field is the original's string.
#[inline(never)]
pub(crate) fn order_message(o: &SignedOrder) -> Result<Vec<u8>> {
    validate_market_symbol(&o.market)?;
    let mut m: Vec<u8> = Vec::with_capacity(320);
    m.extend_from_slice(ORDER_PREFIX.as_bytes());
    field(&mut m, &o.market);
    field(&mut m, side_str(o.side)?);
    field(&mut m, otype_str(o.otype)?);
    number(&mut m, o.limit_price);
    number(&mut m, o.trigger_price);
    field(&mut m, trigger_source_str(o.trigger_source)?);
    field(&mut m, trigger_direction_str(o.trigger_direction)?);
    number(&mut m, u64::from(o.trigger_max_age_secs));
    number(&mut m, o.size);
    field(&mut m, tif_str(o.tif)?);
    m.push(b'|');
    m.push(b'0' + u8::from(o.reduce_only));
    m.push(b'0' + u8::from(o.post_only));
    field(&mut m, margin_mode_str(o.margin_mode)?);
    number(&mut m, u64::from(o.leverage_bps));
    number(&mut m, u64::from(o.initial_margin_bps));
    number(&mut m, o.client_order_id);
    number(&mut m, o.parent_order_id);
    number(&mut m, o.oco_group_id);
    field(&mut m, &o.trader.to_string());
    number(&mut m, u64::from(o.account_index));
    field(&mut m, &o.agent.to_string());
    number(&mut m, o.nonce);
    m.push(b'|');
    decimal(&mut m, o.expiry < 0, o.expiry.unsigned_abs());
    Ok(m)
}

/// canonical_order_digest over `order_message`: one SHA-256 of the signed
/// message. Not `settle_order::order_digest`, which hashes this digest again.
#[inline(never)]
pub(crate) fn order_digest(o: &SignedOrder) -> Result<[u8; 32]> {
    let message = order_message(o)?;
    Ok(solana_sha256_hasher::hash(&message).to_bytes())
}

#[cfg(test)]
mod tests;
