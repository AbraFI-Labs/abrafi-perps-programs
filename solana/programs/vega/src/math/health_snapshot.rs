//! Pure maths of the health snapshot: the mark/safety divergence check, one
//! leg's unrealized P&L at a price, the pre-liquidation hold's bounds, and
//! the credit a collateral deposit earns against a snapshot.
//!
//! Units: prices 6 decimals; P&L, equity and margins in exact units (cash
//! units × `BASE_SCALE`); collateral values in cash units, as
//! `math::collateral` gives them.
use crate::clearing::BASE_SCALE;
use crate::errors::VegaError;
use crate::math::collateral::{collateral_credit, recognized, token_value, CollateralValue};
use anchor_lang::prelude::*;

const BPS: u128 = 10_000;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

/// Whether mark and safety agree: `|mark − safety| × 10,000 ≤ bps × mark`
/// (exactly at the limit passes). A zero mark never agrees.
pub fn divergence_ok(mark: u64, safety: u64, bps: u16) -> bool {
    if mark == 0 || safety == 0 {
        return false;
    }
    let diff = u128::from(mark.abs_diff(safety));
    diff * BPS <= u128::from(bps) * u128::from(mark)
}

/// One leg's unrealized P&L at `price` less its pending funding, exact
/// units: `(quantity × price − basis) × BASE_SCALE − pending`, as the shared
/// cross-health reader computes it at the mark.
pub fn leg_upnl(quantity: i128, basis: i128, pending_funding: i128, price: u64) -> Result<i128> {
    quantity
        .checked_mul(i128::from(price))
        .and_then(|v| v.checked_sub(basis))
        .and_then(|v| v.checked_mul(BASE_SCALE))
        .and_then(|v| v.checked_sub(pending_funding))
        .ok_or_else(overflow)
}

/// The maintenance requirement of one cross leg valued at `price`, exact
/// units, rounded DOWN: a lower bound, used only to decide the hold, so a
/// borderline account is never held.
pub fn mm_lower_bound(quantity: i128, price: u64, maintenance_bps: u16) -> Result<i128> {
    let notional = quantity
        .checked_abs()
        .and_then(|q| q.checked_mul(i128::from(price)))
        .ok_or_else(overflow)?;
    notional
        .checked_mul(i128::from(maintenance_bps))
        .map(|v| v / 10_000)
        .and_then(|v| v.checked_mul(BASE_SCALE))
        .ok_or_else(overflow)
}

/// The hold's equity upper bound: `cash + Σ max(uPnL at mark, uPnL at
/// safety) + R`, exact units. Never below the true cross equity: with
/// collateral margin off collateral counts 0 and debt only lowers equity;
/// under the line cap collateral counts at most `min(H, P + R)` and the debt
/// is at least P, so collateral − debt ≤ R.
pub fn equity_upper_bound(cash: i128, legs: &[(i128, i128)], reserved: i128) -> Result<i128> {
    let mut sum = cash.checked_add(reserved).ok_or_else(overflow)?;
    for (at_mark, at_safety) in legs {
        sum = sum
            .checked_add(*at_mark.max(at_safety))
            .ok_or_else(overflow)?;
    }
    Ok(sum)
}

/// Whether part 1 sets the hold: the upper bound is strictly below the MM
/// lower bound (equal is not held).
pub fn hold_due(upper_bound: i128, mm_lower: i128) -> bool {
    upper_bound < mm_lower
}

/// The snapshot inputs a collateral deposit's credit is computed from.
#[derive(Clone, Debug)]
pub struct CreditBase {
    /// Every snapshot mint's counted value and share, deposits credited
    /// since part 2 included, in mint order.
    pub values: Vec<CollateralValue>,
    /// Own cash at part 2 (cross cash less the line's debt, floored at 0),
    /// cash units: the cash part of the share base.
    pub own_cash: u128,
    /// Drawn principal and reservation (atoms) and the recognition mode.
    pub principal: u64,
    pub reserved: u64,
    pub recognition: u8,
}

/// The credit one deposit earns, cash units, rounded down, and the token's
/// new counted value: the deposit is valued at `price × (1 − band) ×
/// (1 − haircut)` and only the increase it makes in the recognized credit
/// counts (under the line cap, the increase in `min(H, P + R)`).
pub fn collateral_deposit_credit(
    base: &CreditBase,
    index: usize,
    amount: u64,
    decimals: u8,
    price: u64,
    haircut_bps: u16,
    band_bps: u16,
) -> Result<(u128, u128)> {
    let banded = u128::from(price)
        .checked_mul(BPS.saturating_sub(u128::from(band_bps)))
        .map(|v| v / BPS)
        .ok_or_else(overflow)?;
    let banded = u64::try_from(banded).map_err(|_| overflow())?;
    let added = token_value(amount, decimals, Some(banded), haircut_bps)?;
    let mut after = base.values.clone();
    let slot = after.get_mut(index).ok_or_else(overflow)?;
    slot.value = slot.value.checked_add(added).ok_or_else(overflow)?;
    let new_value = slot.value;
    let cap = |h: u128| recognized(h, base.principal, base.reserved, base.recognition);
    let before = cap(collateral_credit(&base.values, base.own_cash)?)?;
    let now = cap(collateral_credit(&after, base.own_cash)?)?;
    Ok((now.saturating_sub(before), new_value))
}

/// The cash account's three snapshot counters, cash units: health-improving
/// quote and collateral credits and the forced-purchase debit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SnapshotCounters {
    pub quote_credit: u128,
    pub collateral_credit: u128,
    pub quote_debit: u128,
}

/// The most interest (and reservation fee) a line can accrue on `owed` cash
/// units over `elapsed` seconds, cash units, rounded up: charged at the rate
/// model's maximum, which no configured rate or fee exceeds, so a rate
/// change since the snapshot can only understate equity.
pub fn interest_bound(owed: u128, elapsed: i64) -> Result<u128> {
    use vega_liquidity::constants::{INTEREST_DENOMINATOR, MAX_RATE_BPS, MAX_RESERVATION_FEE_BPS};
    if owed == 0 || elapsed <= 0 {
        return Ok(0);
    }
    let rate = u128::from(MAX_RATE_BPS.max(u32::from(MAX_RESERVATION_FEE_BPS)));
    let secs = u128::try_from(elapsed).map_err(|_| overflow())?;
    crate::math::copy::mul_div_ceil(
        owed,
        rate.checked_mul(secs).ok_or_else(overflow)?,
        INTEREST_DENOMINATOR,
    )
    .ok_or_else(overflow)
}

/// A snapshot's equity now (exact units): the snapshot equity, plus the
/// quote and collateral credits since part 2, less the forced-purchase debit
/// since part 2 and the interest bound on `owed` (debt and reservation,
/// cash units) since part 2. Every consumer of a completed snapshot reads
/// equity through this, so none can forget the debit. A counter below its
/// mark is impossible (they only grow) and fails closed.
///
/// Known slack, in the trader's favour: interest since part 2 also lowers
/// own cash, so a token capped by its share can count up to the interest
/// less than part 2 recorded, and that second effect is not charged here.
/// It is at most the interest bound itself, about 1.9e-6 × `owed` at the
/// rate model's maximum rate and the policy's longest snapshot age, so it
/// is left as is rather than charged twice.
pub fn adjusted_equity(
    equity: i128,
    at: SnapshotCounters,
    now: SnapshotCounters,
    owed: u128,
    elapsed: i64,
) -> Result<i128> {
    let growth = |now: u128, at: u128| -> Result<i128> {
        let g = now.checked_sub(at).ok_or_else(overflow)?;
        i128::try_from(g)
            .map_err(|_| overflow())?
            .checked_mul(BASE_SCALE)
            .ok_or_else(overflow)
    };
    let interest = i128::try_from(interest_bound(owed, elapsed)?)
        .map_err(|_| overflow())?
        .checked_mul(BASE_SCALE)
        .ok_or_else(overflow)?;
    let quote = growth(now.quote_credit, at.quote_credit)?;
    let collateral = growth(now.collateral_credit, at.collateral_credit)?;
    let debit = growth(now.quote_debit, at.quote_debit)?;
    equity
        .checked_add(quote)
        .and_then(|e| e.checked_add(collateral))
        .and_then(|e| e.checked_sub(debit))
        .and_then(|e| e.checked_sub(interest))
        .ok_or_else(overflow)
}

/// One snapshot leg: signed size, notional, IM and MM requirements and uPnL
/// at the leg's anchor mark (exact units, requirements rounded up).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SnapshotLeg {
    pub quantity: i128,
    pub notional: u128,
    pub im_req: u128,
    pub mm_req: u128,
    pub upnl: i128,
}

/// The leg after a fill reduced it to `quantity` with `basis` (the fill
/// settled the leg's funding, so nothing is pending), valued at the part-1
/// `anchor_mark` like every other leg of the snapshot. The requirements are
/// the old ones scaled to the smaller size and rounded up: a requirement
/// rate never rises as the size falls, so the scaled value is never below
/// the one a fresh read would give. Anything but a reduction toward zero is
/// refused (`EventLocked`): a locked account only ever reduces.
pub fn reduced_leg(
    old: SnapshotLeg,
    quantity: i128,
    basis: i128,
    anchor_mark: u64,
) -> Result<SnapshotLeg> {
    let same_side = quantity == 0 || (quantity > 0) == (old.quantity > 0);
    require!(
        old.quantity != 0 && same_side && quantity.unsigned_abs() <= old.quantity.unsigned_abs(),
        crate::errors::LiquidationError::EventLocked
    );
    if quantity == 0 {
        return Ok(SnapshotLeg::default());
    }
    let (new_size, old_size) = (quantity.unsigned_abs(), old.quantity.unsigned_abs());
    let scale_up = |v: u128| {
        crate::math::copy::mul_div_ceil(v, new_size, old_size).ok_or_else(overflow)
    };
    Ok(SnapshotLeg {
        quantity,
        notional: new_size
            .checked_mul(u128::from(anchor_mark))
            .ok_or_else(overflow)?,
        im_req: scale_up(old.im_req)?,
        mm_req: scale_up(old.mm_req)?,
        upnl: leg_upnl(quantity, basis, 0, anchor_mark)?,
    })
}

/// What a cash fall can take from collateral counted under its share cap,
/// exact units, rounded up. Each token counts at most its share of the
/// concentration base, collateral plus own cash (cross cash less `debt`,
/// the line's debt in cash units, floored at 0: `collateral_credit`), so the
/// base falls only by what own cash fell,
/// `max(cash_before − debt, 0) - max(cash_before + cash_delta − debt, 0)`,
/// taken in whole cash units rounded up (the base floors cash to whole
/// units). A token's counted value falls by at most its share of that, and
/// not at all at a share of 10000: its cap, the whole base, is never below
/// its own value. Bounded by the recognized collateral (cash units). Zero
/// when cash did not fall, own cash was not positive, or collateral counts
/// nothing.
pub fn collateral_share_charge(
    cash_before: i128,
    cash_delta: i128,
    debt: u128,
    shares_bps: &[u16],
    recognized: u128,
) -> Result<i128> {
    if cash_delta >= 0 || recognized == 0 {
        return Ok(0);
    }
    let debt_exact = i128::try_from(debt)
        .ok()
        .and_then(|d| d.checked_mul(BASE_SCALE))
        .ok_or_else(overflow)?;
    let own_before = cash_before.checked_sub(debt_exact).ok_or_else(overflow)?;
    let own_after = own_before.checked_add(cash_delta).ok_or_else(overflow)?;
    let fall = own_before.max(0).checked_sub(own_after.max(0)).ok_or_else(overflow)?;
    if fall <= 0 {
        return Ok(0);
    }
    let fall_units = u128::try_from(fall)
        .map_err(|_| overflow())?
        .div_ceil(BASE_SCALE.unsigned_abs());
    let mut units = 0u128;
    for &share in shares_bps {
        if u128::from(share) >= BPS {
            continue;
        }
        let part = crate::math::copy::mul_div_ceil(fall_units, u128::from(share), BPS).ok_or_else(overflow)?;
        units = units.checked_add(part).ok_or_else(overflow)?;
    }
    let charge = units.min(recognized)
        .checked_mul(BASE_SCALE.unsigned_abs())
        .ok_or_else(overflow)?;
    i128::try_from(charge).map_err(|_| overflow())
}

/// The snapshot after one reducing fill of `old` to `new` that moved cross
/// cash by `cash_delta` (exact units: realized P&L, settled funding, fees,
/// queued or paid gains): equity, IM and MM. Equity moves by the cash change
/// plus the change in the leg's uPnL at the anchor, less `charge` (the
/// collateral-cap charge and any liquidation fee); IM and MM fall by what
/// the leg's requirements fell.
pub fn equity_after_reduction(
    totals: (i128, u128, u128),
    old: SnapshotLeg,
    new: SnapshotLeg,
    cash_delta: i128,
    charge: i128,
) -> Result<(i128, u128, u128)> {
    let (equity, im, mm) = totals;
    let equity = equity
        .checked_add(cash_delta)
        .and_then(|e| e.checked_sub(old.upnl))
        .and_then(|e| e.checked_add(new.upnl))
        .and_then(|e| e.checked_sub(charge))
        .ok_or_else(overflow)?;
    let im = im
        .checked_sub(old.im_req.checked_sub(new.im_req).ok_or_else(overflow)?)
        .ok_or_else(overflow)?;
    let mm = mm
        .checked_sub(old.mm_req.checked_sub(new.mm_req).ok_or_else(overflow)?)
        .ok_or_else(overflow)?;
    Ok((equity, im, mm))
}

/// The change in a snapshot's equity (exact units) when the shares it
/// valued at `rate_at` are valued at `rate` instead: `shares_at × (rate −
/// rate_at)`. A fall is charged rounded up and a rise credited rounded down,
/// both against the trader. Exact for the shares the equity values at
/// `rate_at`: every write of a cash delta into an event snapshot first
/// rebases it at its own rate (`SnapshotData::rebase_rate`), so a delta
/// measured at one rate is never revalued at another. Shares are
/// cash-scale units, rates USDaf per share × 10^9. Nothing held, or a
/// snapshot with no rate recorded and no shares, adjusts nothing; a
/// snapshot that held shares without a rate is refused (`ShareConversion`).
pub fn rate_adjustment(shares_at: i128, rate_at: u64, rate: u64) -> Result<i128> {
    if shares_at == 0 || rate == rate_at {
        return Ok(0);
    }
    require!(
        shares_at > 0 && rate_at > 0 && rate > 0,
        crate::errors::SettlementRateError::ShareConversion
    );
    // exact = shares × Δrate × BASE_SCALE / 10^9.
    let per = u128::from(crate::math::settlement_rate::RATE_SCALE)
        / BASE_SCALE.unsigned_abs();
    let held = shares_at.unsigned_abs();
    let diff = u128::from(rate.abs_diff(rate_at));
    let product = held.checked_mul(diff).ok_or_else(overflow)?;
    if rate > rate_at {
        i128::try_from(product / per).map_err(|_| overflow())
    } else {
        let charge = product.div_ceil(per);
        i128::try_from(charge).map(|c| -c).map_err(|_| overflow())
    }
}

#[cfg(test)]
mod tests;
