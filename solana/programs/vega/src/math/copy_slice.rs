//! Pure plan arithmetic of a copy slice: the midpoint from the signed best bid
//! and ask, the plan fixed at seal (crossing, served capacities, one slice
//! price), each excess-side follower's allowed share, and the price residual
//! a slice keeps between its followers' price and their counterparties'.
//!
//! Units: quantities base atoms, prices USD micro-units per base unit,
//! residual and gaps cash numerator units (base atoms × price micro-units).
//! `[side][phase]` arrays index `SIDE_BUY` / `SIDE_SELL`, then `EXIT` / `ENTRY`.
use crate::{
    errors::{CopyError, VegaError},
    instructions::copy::policy::{MidpointRounding, MIDPOINT_ROUNDING},
    math::copy::{mul_div_floor, round_down_to_lot},
};
use anchor_lang::prelude::*;

pub use crate::instructions::settlement::auth::order::{SIDE_BUY, SIDE_SELL};
pub use crate::state::copy::{SLICE_ENTRY as ENTRY, SLICE_EXIT as EXIT};

const BPS: u128 = 10_000;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

/// The band a reserved maker's price must be within: the slice band ceiling,
/// narrowed to the market's fill band. Every chunk leg is held to the fill
/// band, so a maker outside it could be reserved but never filled, and a
/// slice sealed with only such makers could not settle.
pub fn maker_band_bps(slice_band_bps: u16, fill_band_bps: u16) -> u16 {
    match (slice_band_bps, fill_band_bps) {
        (0, f) => f,
        // Unreachable from a market: the rules region refuses a fill band of
        // 0. Kept so that 0 means "off" for either input, as in
        // `within_band`, rather than narrowing every maker to the index.
        (s, 0) => s,
        (s, f) => s.min(f),
    }
}

/// Whether `price` is within `band_bps` of `index`, inclusive; a band of 0 is
/// off. Exact: `|price − index| × 10,000 ≤ band × index`, no division.
pub fn within_band(price: u64, index: u64, band_bps: u16) -> bool {
    if band_bps == 0 {
        return true;
    }
    let distance = u128::from(price.abs_diff(index));
    // Both products fit: u64 × 10,000 and u16 × u64 are below 2^128.
    distance * BPS <= u128::from(band_bps) * u128::from(index)
}

/// The slice midpoint from the signed best bid and ask. Refuses a missing,
/// locked or crossed book, a spread wider than `max_spread_bps` of the index
/// (`BboInvalid`), and a midpoint outside `max_band_bps` of the index
/// (`SliceBand`); a ceiling of 0 is off. No other price is ever substituted.
pub fn midpoint(
    bid: u64,
    ask: u64,
    index: u64,
    max_spread_bps: u16,
    max_band_bps: u16,
) -> Result<u64> {
    require!(bid != 0 && ask != 0 && bid < ask, CopyError::BboInvalid);
    if max_spread_bps != 0 || max_band_bps != 0 {
        require!(index != 0, CopyError::InvalidPrice);
    }
    if max_spread_bps != 0 {
        let spread = u128::from(ask - bid);
        require!(
            spread * BPS <= u128::from(max_spread_bps) * u128::from(index),
            CopyError::BboInvalid
        );
    }
    let mid = match MIDPOINT_ROUNDING {
        // Rounded down: bid < mid-or-equal < ask, so the result is a valid
        // price strictly inside the book or at the bid.
        MidpointRounding::FloorMicro => (u128::from(bid) + u128::from(ask)) / 2,
    };
    let mid = u64::try_from(mid).map_err(|_| overflow())?;
    require!(within_band(mid, index, max_band_bps), CopyError::SliceBand);
    Ok(mid)
}

/// What a sealed slice may serve and at what price.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlicePlan {
    /// The side with more demand, `None` when both are equal.
    pub excess_side: Option<u8>,
    /// Base atoms crossed between the two sides at the midpoint: the whole
    /// deficit side.
    pub cross: u64,
    /// Base atoms reserved on makers for the excess side.
    pub maker_total: u64,
    /// Excess-side capacity for exits, then entries; exits first.
    pub served: [u64; 2],
    /// The one price of every excess-side follower: the midpoint and the
    /// makers' prices averaged by quantity, rounded against the follower.
    /// The midpoint when there is no excess side. 0 when an excess side has
    /// no capacity (no crossing and no maker): no leg may be priced at it, so
    /// the caller refuses or skips such a slice.
    pub slice_price: u64,
}

fn side_total(d: [u64; 2]) -> Result<u64> {
    d[EXIT].checked_add(d[ENTRY]).ok_or_else(overflow)
}

/// What the committed demand alone fixes: the excess side (`None` when both
/// sides are equal), the crossing (the smaller side's total) and the excess
/// left after crossing, which is the most the makers may reserve. Demand
/// must be lot multiples (`DemandMismatch`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DemandShape {
    pub excess_side: Option<u8>,
    pub cross: u64,
    pub room: u64,
}

pub fn demand_shape(demand: [[u64; 2]; 2], lot: u64) -> Result<DemandShape> {
    require!(lot > 0, CopyError::InvalidLot);
    require!(
        demand.iter().flatten().all(|d| d % lot == 0),
        CopyError::DemandMismatch
    );
    let buy = side_total(demand[usize::from(SIDE_BUY)])?;
    let sell = side_total(demand[usize::from(SIDE_SELL)])?;
    let excess_side = match buy.cmp(&sell) {
        std::cmp::Ordering::Greater => Some(SIDE_BUY),
        std::cmp::Ordering::Less => Some(SIDE_SELL),
        std::cmp::Ordering::Equal => None,
    };
    let cross = buy.min(sell);
    Ok(DemandShape {
        excess_side,
        cross,
        room: buy.max(sell) - cross,
    })
}

/// The plan from the committed demand, the midpoint (needed only when both
/// sides have demand) and the reserved makers `(price, reserve)`.
///
/// Demand must be lot multiples, and the makers may reserve at most the
/// excess left after crossing (`DemandMismatch`). Capacity `C = cross +
/// makers`; `N = cross × mid + Σ reserve × price`; the slice price is
/// `ceil(N / C)` for a buy excess and `floor(N / C)` for a sell excess, so the
/// excess side pays at most one price micro-unit per base unit more (or
/// receives that much less) than its counterparties get, and the remainder
/// stays with the venue.
pub fn plan(
    demand: [[u64; 2]; 2],
    mid: Option<u64>,
    makers: &[(u64, u64)],
    lot: u64,
) -> Result<SlicePlan> {
    let DemandShape {
        excess_side,
        cross,
        room,
    } = demand_shape(demand, lot)?;
    require!(cross == 0 || mid.is_some(), CopyError::DemandMismatch);
    let mut maker_total: u64 = 0;
    for &(price, reserve) in makers {
        require!(price != 0, CopyError::InvalidPrice);
        require!(reserve != 0 && reserve % lot == 0, CopyError::MakerReserve);
        maker_total = maker_total.checked_add(reserve).ok_or_else(overflow)?;
    }
    require!(maker_total <= room, CopyError::DemandMismatch);
    let Some(side) = excess_side else {
        return Ok(SlicePlan {
            excess_side,
            cross,
            maker_total,
            served: [0, 0],
            slice_price: mid.unwrap_or(0),
        });
    };
    let capacity = cross.checked_add(maker_total).ok_or_else(overflow)?;
    let wanted = demand[usize::from(side)];
    let exit = wanted[EXIT].min(capacity);
    let served = [exit, wanted[ENTRY].min(capacity - exit)];
    if capacity == 0 {
        return Ok(SlicePlan {
            excess_side,
            cross,
            maker_total,
            served,
            slice_price: 0,
        });
    }
    let mut numerator = u128::from(cross)
        .checked_mul(u128::from(mid.unwrap_or(0)))
        .ok_or_else(overflow)?;
    for &(price, reserve) in makers {
        numerator = u128::from(reserve)
            .checked_mul(u128::from(price))
            .and_then(|v| numerator.checked_add(v))
            .ok_or_else(overflow)?;
    }
    let c = u128::from(capacity);
    let price = if side == SIDE_BUY {
        // Rounded up: a buyer never pays less than its counterparties get.
        numerator / c + u128::from(numerator % c != 0)
    } else {
        // Rounded down: a seller never receives more than they pay.
        numerator / c
    };
    Ok(SlicePlan {
        excess_side,
        cross,
        maker_total,
        served,
        slice_price: u64::try_from(price).map_err(|_| overflow())?,
    })
}

/// The most an excess-side follower sized at `sized` may take of a phase
/// whose capacity `served` falls short of its committed `demand`: its pro-rata
/// share rounded down to a lot, plus one lot so the settler can hand out the
/// largest remainders; never more than `sized`. All of `sized` when the
/// capacity covers the demand; nothing when nothing was demanded. With
/// nothing served it still allows one lot: the slice totals, not this bound,
/// stop the sum from exceeding the capacity, so a caller checks both.
pub fn allowed_share(sized: u64, served: u64, demand: u64, lot: u64) -> Result<u64> {
    require!(lot > 0, CopyError::InvalidLot);
    if demand == 0 {
        return Ok(0);
    }
    if served >= demand {
        return Ok(sized);
    }
    // Rounded down, then down to a lot: the extra lot is the only rounding up.
    let share = mul_div_floor(u128::from(sized), u128::from(served), u128::from(demand))
        .ok_or_else(overflow)?;
    let share = round_down_to_lot(share, lot)?
        .checked_add(u128::from(lot))
        .ok_or_else(overflow)?;
    u64::try_from(share.min(u128::from(sized))).map_err(|_| overflow())
}

/// `quantity × (buyer_price − seller_price)`: what one leg adds to the slice
/// residual (negative when the buyer pays less than the seller receives).
pub fn leg_gap(quantity: u64, buyer_price: u64, seller_price: u64) -> Result<i128> {
    require!(
        buyer_price != 0 && seller_price != 0,
        CopyError::InvalidPrice
    );
    // Both prices fit u64, so their difference fits i128.
    let diff = i128::from(buyer_price) - i128::from(seller_price);
    i128::from(quantity).checked_mul(diff).ok_or_else(overflow)
}

/// The residual after one more leg's gap; refused below zero, so the venue
/// never funds a follower's price.
pub fn residual_after(residual: i128, gap: i128) -> Result<i128> {
    let next = residual.checked_add(gap).ok_or_else(overflow)?;
    require!(next >= 0, CopyError::PriceResidual);
    Ok(next)
}

#[cfg(test)]
mod tests;
