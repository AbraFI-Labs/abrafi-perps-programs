//! Pure copy-trading sizing: how much a follower copies of one leader fill.
//!
//! Units, as in the clearing path:
//! - quantity: six-decimal base atoms (positions are signed `i128`);
//! - price: USD micro-units per base unit;
//! - budget and notional limits: quote micro-units (USD / 10^6);
//! - equity and P&L: cash units (USD / 10^12), so a quote micro-unit is
//!   `CASH_PER_QUOTE_UNIT` cash units and `notional = quantity × price / 10^6`.
//!
//! Every quantity is rounded down (to the atom, then to the lot), against the
//! follower: a copy is never rounded up to reach a lot or a minimum order. The
//! lot is the market's `min_order_size`: a copied size is a whole multiple of
//! it, so it is never below the minimum order.
//! Arithmetic is checked; a result that does not fit is an error, never a
//! wrapped or clamped value.
use anchor_lang::prelude::*;

use crate::clearing::BASE_SCALE;
use crate::errors::{CopyError, VegaError};
use crate::instructions::copy::copy_mandate::CopyMode;
use crate::instructions::settlement::auth::order::{SIDE_BUY, SIDE_SELL};

/// Cash units per quote micro-unit: the clearing path multiplies a quote
/// micro-unit by `BASE_SCALE` exactly once to make cash.
pub const CASH_PER_QUOTE_UNIT: u128 = BASE_SCALE.unsigned_abs();
/// Base atoms per base unit: `quantity × price / BASE_ATOMS_PER_UNIT` is notional.
pub const BASE_ATOMS_PER_UNIT: u128 = BASE_SCALE.unsigned_abs();

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

/// `a × b` as a 256-bit `(high, low)` pair.
fn mul_wide(a: u128, b: u128) -> (u128, u128) {
    const MASK: u128 = u64::MAX as u128;
    let (a1, a0) = (a >> 64, a & MASK);
    let (b1, b0) = (b >> 64, b & MASK);
    let p00 = a0 * b0;
    let p01 = a0 * b1;
    let p10 = a1 * b0;
    let p11 = a1 * b1;
    // Each partial product is below 2^128; the middle sum needs 129 bits.
    let middle = (p00 >> 64) + (p01 & MASK) + (p10 & MASK);
    let low = (p00 & MASK) | (middle << 64);
    let high = p11 + (p01 >> 64) + (p10 >> 64) + (middle >> 64);
    (high, low)
}

/// Exact `floor(a × b / d)`; `None` when `d` is zero or the quotient does not
/// fit in `u128`. The product is formed in 256 bits, so no intermediate can
/// overflow. Not `math::collateral`'s helper: that one needs `(a mod d) × b`
/// to fit 128 bits, and a u64 fill times a cash-unit budget does not.
pub(crate) fn mul_div_floor(a: u128, b: u128, d: u128) -> Option<u128> {
    if d == 0 {
        return None;
    }
    let (high, low) = mul_wide(a, b);
    if high >= d {
        return None;
    }
    // Restoring long division of the 256-bit product, one low bit at a time.
    // `rem < d` holds before each step, so `2 × rem + 1 < 2d` and one
    // subtraction restores it.
    let mut rem = high;
    let mut quotient: u128 = 0;
    for i in (0..128).rev() {
        let carry = rem >> 127;
        rem = (rem << 1) | ((low >> i) & 1);
        quotient <<= 1;
        if carry == 1 || rem >= d {
            rem = rem.wrapping_sub(d);
            quotient |= 1;
        }
    }
    Some(quotient)
}

/// Exact `ceil(a × b / d)`; `None` when `d` is zero or the quotient does not
/// fit in `u128`.
pub(crate) fn mul_div_ceil(a: u128, b: u128, d: u128) -> Option<u128> {
    let q = mul_div_floor(a, b, d)?;
    // q × d < 2^256 because q × d ≤ a × b, so the comparison is exact.
    if mul_wide(q, d) == mul_wide(a, b) {
        Some(q)
    } else {
        q.checked_add(1)
    }
}

/// Cash units to quote micro-units, rounded down (toward negative infinity,
/// so a loss never shrinks in quote units).
#[cfg(test)]
pub fn cash_to_quote_floor(cash: i128) -> i128 {
    cash.div_euclid(BASE_SCALE)
}

/// `max(0, budget + min(0, cumulative_pnl))` in cash units: losses shrink the
/// budget (to zero at most), gains never grow it.
pub fn effective_budget(budget: u64, cumulative_pnl: i128) -> Result<u128> {
    let budget = u128::from(budget)
        .checked_mul(CASH_PER_QUOTE_UNIT)
        .ok_or_else(overflow)?;
    Ok(if cumulative_pnl < 0 {
        budget.saturating_sub(cumulative_pnl.unsigned_abs())
    } else {
        budget
    })
}

/// The leader equity used for sizing, in cash units, accepted only when
/// positive and computed in the current slot: the slice reads it from the
/// leader's account in the same transaction, so any other slot is stale.
#[cfg(test)]
pub fn check_equity(equity: i128, observed_slot: u64, now_slot: u64) -> Result<u128> {
    require!(observed_slot == now_slot, CopyError::StaleEquity);
    require!(equity > 0, CopyError::NonPositiveEquity);
    Ok(equity.unsigned_abs())
}

/// `floor(leader_quantity × effective_budget / leader_equity)`, base atoms.
/// `effective_budget` and `leader_equity` are both cash units.
pub fn desired_quantity(
    leader_quantity: u128,
    effective_budget: u128,
    leader_equity: u128,
) -> Result<u128> {
    require!(leader_equity > 0, CopyError::NonPositiveEquity);
    mul_div_floor(leader_quantity, effective_budget, leader_equity).ok_or_else(overflow)
}

/// `quantity` rounded down to a whole number of lots (`min_order_size`).
pub fn round_down_to_lot(quantity: u128, lot: u64) -> Result<u128> {
    require!(lot > 0, CopyError::InvalidLot);
    let lot = u128::from(lot);
    Ok(quantity - quantity % lot)
}

/// The largest quantity whose notional at `price` fits `notional`:
/// `floor(notional × 10^6 / price)`.
pub fn notional_to_quantity(notional: u64, price: u64) -> Result<u128> {
    require!(price > 0, CopyError::InvalidPrice);
    let scaled = u128::from(notional)
        .checked_mul(BASE_ATOMS_PER_UNIT)
        .ok_or_else(overflow)?;
    Ok(scaled / u128::from(price))
}

/// Room left under a limit that is always on (a mandate term), quote units.
pub fn room(limit: u64, used: u64) -> Option<u64> {
    Some(limit.saturating_sub(used))
}

/// Room left under a protocol ceiling; `None` when the ceiling is off (`0`).
pub fn ceiling_room(ceiling: u64, used: u64) -> Option<u64> {
    (ceiling != crate::state::copy::COPY_CEILING_OFF).then(|| ceiling.saturating_sub(used))
}

/// The copy decision for one entry leg.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyDecision {
    /// Every limit allows the whole desired size (after lot rounding).
    Full(u128),
    /// Positive, but a limit cut it below the desired size.
    Partial(u128),
    /// Nothing to copy: less than one lot after limits and rounding.
    Skip,
}

/// Caps an entry at every notional room (`None` = no limit), rounds down to a
/// multiple of the market's `min_order_size`, and decides full, partial or
/// skip. Rooms are quote units at the fill `price`: remaining budget, mandate
/// exposure, per-order and protocol ceilings. Less than one lot is skipped,
/// never rounded up.
pub fn size_entry(
    desired: u128,
    price: u64,
    min_order_size: u64,
    rooms: &[Option<u64>],
) -> Result<CopyDecision> {
    let desired = round_down_to_lot(desired, min_order_size)?;
    let mut allowed = desired;
    for limit in rooms.iter().flatten() {
        allowed = allowed.min(notional_to_quantity(*limit, price)?);
    }
    let allowed = round_down_to_lot(allowed, min_order_size)?;
    Ok(if allowed == 0 {
        CopyDecision::Skip
    } else if allowed == desired {
        CopyDecision::Full(allowed)
    } else {
        CopyDecision::Partial(allowed)
    })
}

/// The leader's position transition in one market. Append-only: events carry
/// the Borsh tag, which is the variant index.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intent {
    Open,
    Increase,
    Decrease,
    Close,
    /// Sign change: an exit of the whole holding, then an entry the other way.
    Flip,
}

/// Classifies `before → after`; an unchanged position is refused.
pub fn classify(before: i128, after: i128) -> Result<Intent> {
    require!(before != after, CopyError::NoPositionChange);
    Ok(if before == 0 {
        Intent::Open
    } else if after == 0 {
        Intent::Close
    } else if (before > 0) != (after > 0) {
        Intent::Flip
    } else if after.unsigned_abs() > before.unsigned_abs() {
        Intent::Increase
    } else {
        Intent::Decrease
    })
}

/// How much of the attributed holding an exit takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitShare {
    All,
    /// `reduced / of` of the holding: the leader's reduction over its size before.
    Fraction {
        reduced: u128,
        of: u128,
    },
}

/// An entry to size: the follower's side and the leader quantity it mirrors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub side: u8,
    pub leader_quantity: u128,
}

/// The legs of one copy: an exit (reduce-only, on the attributed holding),
/// then an entry. A flip has both, in that order; it is never one net trade.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CopyLegs {
    pub intent: Intent,
    pub exit: Option<ExitShare>,
    pub entry: Option<Entry>,
}

/// The side that moves a position from `before` to `after` (`after > before`
/// buys).
fn trade_side(before: i128, after: i128) -> u8 {
    if after > before {
        SIDE_BUY
    } else {
        SIDE_SELL
    }
}

/// The follower's entry side: the leader's in `Copy`, the opposite in `Fade`.
/// A byte that is neither side is refused, never mapped.
pub fn entry_side(leader_side: u8, mode: CopyMode) -> Result<u8> {
    Ok(match (mode, leader_side) {
        (CopyMode::Copy, SIDE_BUY) | (CopyMode::Fade, SIDE_SELL) => SIDE_BUY,
        (CopyMode::Copy, SIDE_SELL) | (CopyMode::Fade, SIDE_BUY) => SIDE_SELL,
        _ => return err!(CopyError::InvalidSide),
    })
}

/// Splits the leader's transition into the follower's legs.
pub fn copy_legs(before: i128, after: i128, mode: CopyMode) -> Result<CopyLegs> {
    let intent = classify(before, after)?;
    let side = entry_side(trade_side(before, after), mode)?;
    let (exit, entry) = match intent {
        Intent::Open | Intent::Increase => {
            // Same sign (or from flat): the added size is the absolute growth.
            let added = after.unsigned_abs() - before.unsigned_abs();
            (
                None,
                Some(Entry {
                    side,
                    leader_quantity: added,
                }),
            )
        }
        Intent::Decrease => {
            let reduced = before.unsigned_abs() - after.unsigned_abs();
            (
                Some(ExitShare::Fraction {
                    reduced,
                    of: before.unsigned_abs(),
                }),
                None,
            )
        }
        Intent::Close => (Some(ExitShare::All), None),
        Intent::Flip => (
            Some(ExitShare::All),
            Some(Entry {
                side,
                leader_quantity: after.unsigned_abs(),
            }),
        ),
    };
    Ok(CopyLegs {
        intent,
        exit,
        entry,
    })
}

/// Base atoms of a leader run's exit part an exit may still mirror once the
/// part made during a compliance hold (`held`) is taken out. The exit part is
/// what the run reduces, `min(quantity, |before|)`, for a decrease, close or
/// flip, and the whole run for an open or increase (a follower's forced exit
/// of an opposite holding follows that entry). The record never counts more
/// held atoms than the exit part (checked in debug builds); the difference
/// still saturates at 0.
pub fn unheld_exit_part(intent: Intent, before: i128, quantity: u64, held: u64) -> u128 {
    let part = match intent {
        Intent::Open | Intent::Increase => u128::from(quantity),
        Intent::Decrease | Intent::Close | Intent::Flip => {
            u128::from(quantity).min(before.unsigned_abs())
        }
    };
    debug_assert!(u128::from(held) <= part, "held part above the exit part");
    part.saturating_sub(u128::from(held))
}

/// The exit quantity from the attributed `holding`: all of it, or
/// `floor(|holding| × reduced / of)` rounded down to a multiple of the
/// market's `min_order_size`. No holding is no exit. A full exit takes the
/// exact holding, unrounded, so it ends flat. `holding` is the attributed
/// holding of the current activation (`CopyPosition::attributed_for`).
pub fn exit_quantity(holding: i128, share: ExitShare, min_order_size: u64) -> Result<u128> {
    require!(min_order_size > 0, CopyError::InvalidLot);
    let held = holding.unsigned_abs();
    match share {
        ExitShare::All => Ok(held),
        ExitShare::Fraction { reduced, of } => {
            require!(of > 0 && reduced <= of, CopyError::NoPositionChange);
            round_down_to_lot(
                mul_div_floor(held, reduced, of).ok_or_else(overflow)?,
                min_order_size,
            )
        }
    }
}

/// The side that reduces `holding` toward zero; `None` when flat. It follows
/// the holding, not the leader, so a fade exit also reduces.
pub fn exit_side(holding: i128) -> Option<u8> {
    match holding {
        0 => None,
        h if h > 0 => Some(SIDE_SELL),
        _ => Some(SIDE_BUY),
    }
}

/// Notional of `quantity` at `price`, quote units, rounded up: exposure added
/// by an entry is never understated.
pub fn notional_up(quantity: u128, price: u64) -> Result<u64> {
    let product = quantity
        .checked_mul(u128::from(price))
        .ok_or_else(overflow)?;
    let up = product
        .checked_add(BASE_ATOMS_PER_UNIT - 1)
        .ok_or_else(overflow)?
        / BASE_ATOMS_PER_UNIT;
    u64::try_from(up).map_err(|_| overflow())
}

/// How far `price` is on the trader's adverse side of `reference`: above it
/// for a buy, below it for a sell; 0 when the price is better.
fn adverse(price: u64, reference: u64, side: u8) -> Result<u64> {
    Ok(match side {
        SIDE_BUY => price.saturating_sub(reference),
        SIDE_SELL => reference.saturating_sub(price),
        _ => return err!(CopyError::InvalidSide),
    })
}

/// The price tolerance a copy leg is checked against: the mandate's own
/// (entry or exit) tolerance, never more than a quarter of the market's
/// maintenance-margin rate, rounded down (a 5% rate allows at most 125 bps).
/// A copy should not lose to slippage a large share of the margin that keeps
/// the position open; a tighter mandate tolerance is never loosened.
pub fn effective_tolerance_bps(mandate_bps: u16, maintenance_bps: u16) -> u16 {
    mandate_bps.min(maintenance_bps / 4)
}

/// Whether a trade on `side` at `price` is within `tolerance_bps` of the
/// `reference` price on its adverse side:
/// `adverse × 10,000 ≤ tolerance_bps × reference`. A better price always
/// passes; an invalid side or a zero reference never does.
pub fn adverse_within(price: u64, reference: u64, side: u8, tolerance_bps: u16) -> bool {
    match adverse(price, reference, side) {
        Ok(d) => {
            reference > 0
                && u128::from(d) * 10_000 <= u128::from(tolerance_bps) * u128::from(reference)
        }
        Err(_) => false,
    }
}

/// The adverse slippage of a trade on `side` at `price` against `reference`,
/// in bps, rounded up (reported, never rounded in the trader's disfavour).
pub fn adverse_slippage_bps(price: u64, reference: u64, side: u8) -> Result<u64> {
    require!(reference > 0, CopyError::InvalidPrice);
    let d = u128::from(adverse(price, reference, side)?);
    let r = u128::from(reference);
    let bps = (d * 10_000).div_ceil(r);
    u64::try_from(bps).map_err(|_| overflow())
}

/// Whether an attributed `holding` is on the other side of a trade on `side`
/// (an entry on `side` would then reduce it instead of adding to it).
pub fn holds_opposite(holding: i128, side: u8) -> bool {
    (holding > 0 && side == SIDE_SELL) || (holding < 0 && side == SIDE_BUY)
}

/// An exit of the attributed `holding` can only reduce the follower's actual
/// position: at most its size, and nothing when the actual position is flat or
/// on the other side (the follower changed it by hand).
pub fn cap_exit(quantity: u128, holding: i128, actual: i128) -> u128 {
    if holding == 0 || actual == 0 || (holding > 0) != (actual > 0) {
        return 0;
    }
    quantity.min(actual.unsigned_abs())
}

/// The holding and its entry notional after `exited` base atoms of it left:
/// the notional falls pro rata, rounded up so the exposure left is never
/// understated, and is 0 once the holding is 0.
pub fn after_exit(holding: i128, open_notional: u64, exited: u128) -> Result<(i128, u64)> {
    let held = holding.unsigned_abs();
    // More than the holding cannot leave it; callers cap exits first.
    let left = held.checked_sub(exited).ok_or_else(overflow)?;
    if left == 0 {
        return Ok((0, 0));
    }
    let notional = mul_div_ceil(u128::from(open_notional), left, held).ok_or_else(overflow)?;
    let notional = u64::try_from(notional).map_err(|_| overflow())?;
    let left = i128::try_from(left).map_err(|_| overflow())?;
    Ok((if holding > 0 { left } else { -left }, notional))
}

/// The holding after an entry of `quantity` on `side` with entry notional
/// `notional`. An entry always adds to the holding's side: the slice runs an
/// entry only when no holding is left on the other side (`holds_opposite`),
/// so the refusal here is a defence that the slice never reaches.
pub fn after_entry(
    holding: i128,
    open_notional: u64,
    side: u8,
    quantity: u128,
    notional: u64,
) -> Result<(i128, u64)> {
    let q = i128::try_from(quantity).map_err(|_| overflow())?;
    let delta = match side {
        SIDE_BUY => q,
        SIDE_SELL => -q,
        _ => return err!(CopyError::InvalidSide),
    };
    require!(
        holding == 0 || (holding > 0) == (delta > 0),
        CopyError::NoPositionChange
    );
    let holding = holding.checked_add(delta).ok_or_else(overflow)?;
    let open = open_notional.checked_add(notional).ok_or_else(overflow)?;
    Ok((holding, open))
}

/// The attributed holding never exceeds what the follower actually holds on
/// that side: a follower who closed part by hand keeps only the rest
/// attributed (and its notional pro rata), so a later exit cannot overshoot.
pub fn clamp_to_actual(holding: i128, open_notional: u64, actual: i128) -> Result<(i128, u64)> {
    let keep = cap_exit(holding.unsigned_abs(), holding, actual);
    after_exit(holding, open_notional, holding.unsigned_abs() - keep)
}

/// The turnover window at `now`: a window that has run its length restarts
/// empty. `window_secs == 0` means no turnover ceiling.
pub fn turnover_window(start: i64, used: u64, window_secs: u32, now: i64) -> (i64, u64) {
    if window_secs == 0 {
        return (start, used);
    }
    match start.checked_add(i64::from(window_secs)) {
        Some(end) if now < end && now >= start => (start, used),
        _ => (now, 0),
    }
}

#[cfg(test)]
mod tests;
