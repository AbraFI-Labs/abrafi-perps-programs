//! The trader balance in sUSDaf shares, and the pool's custody in shares.
//!
//! Vega holds only sUSDaf and keeps its books in USD. A trader's balance is
//! a [`Bucket`]: `shares` (sUSDaf, what the trader owns, so the yield
//! accrues to them) and `usd` (an uncovered loss, owed in dollars whatever
//! the rate does). After every write a bucket holds `shares >= 0`,
//! `usd <= 0`, and at most one of them non-zero.
//!
//! Units: both fields are numerators at the cash scale (one 6-decimal atom
//! is `BASE_SCALE` units), so a share-exact unit and a USD-exact unit are
//! the same size and every conversion is scale-free. Rates are USDaf per
//! share × 10^9 (`RATE_SCALE`); [`PAR`] is one share per dollar.
//!
//! The clearing kernel stays in USD. A path that converts reads a bucket's
//! value with [`Bucket::view`] (`usd + floor(shares × R)`, rounded against
//! the trader), runs its USD logic, applies the USD change with
//! [`Bucket::apply`] and normalises: a net debit takes `ceil(L / R)` shares,
//! a net credit pays `floor(G / R)` shares. One conversion per bucket per
//! instruction, always against the user and in favour of the pool; the
//! rounding dust stays in the pool as free shares.
//!
//! A trading fee is the exception (the design's whole-atom rule, owner
//! decision 19 Nov): the trader pays `ceil(fee / R)` shares rounded up to a
//! whole atom and the fee reserve receives exactly those atoms
//! ([`fee_atoms`]), so a fee below one atom costs one atom.
//!
//! The custody side ([`claims`], [`free_shares`], [`require_floor`],
//! [`residual_bookable`]) compares the vault mirror less the fee reserve, in
//! share atoms, with every claim on it in shares.
use crate::clearing::BASE_SCALE;
use crate::errors::{SettlementError, SettlementRateError, VegaError};
use crate::math::settlement_rate as rate;
use anchor_lang::prelude::*;

/// One share per dollar: the rate every path uses until it takes the rate
/// accounts. At par every conversion below is exact.
pub const PAR: u64 = rate::RATE_SCALE;

/// The rate the debt pool's dues and repayments convert at: one share atom
/// per USD atom (the pool's own unit). The debt pool, its loans, the
/// auction fee and the lenders' write-off are kept in that unit until the
/// pool converts at the settlement rate itself, so every site that pays or
/// measures a debt-pool due names this rather than the bare `PAR`.
pub const DEBT_POOL_RATE: u64 = PAR;

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

fn unsigned(v: i128) -> Result<u128> {
    u128::try_from(v).map_err(|_| overflow())
}

fn signed(v: u128) -> Result<i128> {
    i128::try_from(v).map_err(|_| overflow())
}

// The conversions, exact (the identity) at par, so a path at par computes
// and refuses exactly as before shares existed.
fn to_shares_ceil(usd: u128, r: u64) -> Result<u128> {
    if r == PAR {
        return Ok(usd);
    }
    rate::usd_to_shares_ceil(usd, r)
}

fn to_shares_floor(usd: u128, r: u64) -> Result<u128> {
    if r == PAR {
        return Ok(usd);
    }
    rate::usd_to_shares_floor(usd, r)
}

fn to_usd_floor(shares: u128, r: u64) -> Result<u128> {
    if r == PAR {
        return Ok(shares);
    }
    rate::shares_to_usd_floor(shares, r)
}

fn to_usd_ceil(shares: u128, r: u64) -> Result<u128> {
    if r == PAR {
        return Ok(shares);
    }
    rate::shares_to_usd_ceil(shares, r)
}

/// One whole share atom (or USD atom) in share (cash) units.
pub(crate) const ATOM: u128 = BASE_SCALE.unsigned_abs();

/// `atoms` whole share (or USD) atoms in share (cash) units. Cannot
/// overflow: `u64::MAX × 10^6` is below `2^84`.
pub fn atom_units(atoms: u64) -> u128 {
    u128::from(atoms) * ATOM
}

/// The whole atoms in `units` share (cash) units, rounded down; more than
/// `u64` holds is `MathOverflow`. The inverse of [`atom_units`].
pub fn whole_atoms(units: u128) -> Result<u64> {
    u64::try_from(units / ATOM).map_err(|_| overflow())
}

/// The USD value, whole USD atoms rounded down, of `atoms` share atoms at
/// `rate`.
pub fn atoms_value(atoms: u64, rate: u64) -> Result<u64> {
    whole_atoms(atoms_value_floor(atoms, rate)?)
}

/// A trader's balance in one bucket (cross cash or, later, an isolated
/// compartment): shares and an uncovered USD loss, both cash-scale
/// numerators.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bucket {
    pub shares: i128,
    pub usd: i128,
}

/// What normalising a bucket did, for events and checks: shares taken for a
/// loss, shares paid for a credit, the USD loss those shares cleared, and
/// the value (USD units) left with the pool by rounding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Normalised {
    pub shares_debited: u128,
    pub shares_credited: u128,
    pub usd_cleared: u128,
    pub dust_usd: u128,
}

/// The bucket a balance is at par: the positive part is shares, the
/// negative part USD. Lossless (`shares + usd == balance`).
pub fn split_par(balance: i128) -> Bucket {
    if balance >= 0 {
        Bucket {
            shares: balance,
            usd: 0,
        }
    } else {
        Bucket {
            shares: 0,
            usd: balance,
        }
    }
}

impl Bucket {
    /// The balance valued at par (`shares + usd`): what a path that does not
    /// convert yet reads as the trader's cash.
    pub fn par(&self) -> Result<i128> {
        self.shares.checked_add(self.usd).ok_or_else(overflow)
    }

    /// Refuses the shapes no write produces: negative shares or a positive
    /// USD part (`UnsplitBalance`). Shares beside a USD loss are accepted:
    /// a deposit leaves that while the rate is Broken (it credits shares and
    /// cannot convert), and the next converting instruction normalises it.
    pub fn check(self) -> Result<Bucket> {
        require!(
            self.shares >= 0 && self.usd <= 0,
            SettlementRateError::UnsplitBalance
        );
        Ok(self)
    }

    fn held(&self) -> Result<u128> {
        u128::try_from(self.shares).map_err(|_| error!(SettlementRateError::UnsplitBalance))
    }

    /// The USD value a path works with: `usd + floor(shares × R)` (the
    /// shares rounded down, against the trader).
    pub fn view(&self, rate: u64) -> Result<i128> {
        self.check()?;
        let value = signed(to_usd_floor(self.held()?, rate)?)?;
        self.usd.checked_add(value).ok_or_else(overflow)
    }

    /// Applies a USD change (`delta`, cash units) and normalises at `rate`.
    pub fn apply(&self, delta: i128, rate: u64) -> Result<(Bucket, Normalised)> {
        self.check()?;
        Bucket {
            shares: self.shares,
            usd: self.usd.checked_add(delta).ok_or_else(overflow)?,
        }
        .settle(rate)
    }

    /// Credits shares one for one (a deposit): no rate, no rounding.
    pub fn credit_shares(&self, units: i128) -> Result<Bucket> {
        self.check()?;
        require!(units >= 0, VegaError::MathOverflow);
        Ok(Bucket {
            shares: self.shares.checked_add(units).ok_or_else(overflow)?,
            usd: self.usd,
        })
    }

    /// Debits shares one for one (a withdrawal); more than the bucket
    /// holds is `ClearingError::Health`, as a cash debit below zero was.
    pub fn debit_shares(&self, units: i128) -> Result<Bucket> {
        self.check()?;
        require!(units >= 0, VegaError::MathOverflow);
        let shares = self.shares.checked_sub(units).ok_or_else(overflow)?;
        require!(shares >= 0, crate::clearing_core::ClearingError::Health);
        Ok(Bucket {
            shares,
            usd: self.usd,
        })
    }

    /// The whole share atoms this bucket can pay (a fee) while its value,
    /// with the sub-unit `carry` (USD, 1e-18, `|carry| < BASE_SCALE`), stays
    /// at or above zero: `(usd + floor(left × R)) × BASE_SCALE + carry >= 0`
    /// for the shares `left` after paying. At par this is today's whole
    /// atoms of the balance with its carry.
    pub fn spendable_atoms(&self, carry: i128, rate: u64) -> Result<u64> {
        let b = self.check()?;
        // The value the shares left must keep: the USD loss, plus one unit
        // when a negative carry would take a zero balance below zero.
        let keep = b
            .usd
            .unsigned_abs()
            .checked_add(u128::from(carry < 0))
            .ok_or_else(overflow)?;
        let keep_shares = if keep == 0 {
            0
        } else {
            to_shares_ceil(keep, rate)?
        };
        let atoms = b.held()?.saturating_sub(keep_shares) / ATOM;
        u64::try_from(atoms).map_err(|_| overflow())
    }

    /// Restores `shares >= 0`, `usd <= 0`, at most one non-zero:
    /// - a USD loss is absorbed by the shares: `s = min(shares, ceil(L / R))`
    ///   leave, and `min(L, floor(s × R))` of the loss is cleared; what the
    ///   shares cannot cover stays USD (the pending loss);
    /// - a USD credit becomes `floor(G / R)` shares; the remainder (worth
    ///   less than one share unit) stays with the pool.
    pub fn normalise(&self, rate: u64) -> Result<(Bucket, Normalised)> {
        self.check()?.settle(rate)
    }

    /// `normalise` without the stored-shape check: `apply` passes a credit
    /// through a positive USD part.
    fn settle(&self, rate: u64) -> Result<(Bucket, Normalised)> {
        let held = self.held()?;
        let mut out = Normalised::default();
        // Nothing to convert: no shares to absorb a loss, or nothing owed.
        if held == 0 && self.usd <= 0 {
            return Ok((*self, out));
        }
        let bucket = match self.usd.cmp(&0) {
            core::cmp::Ordering::Equal => *self,
            core::cmp::Ordering::Less => {
                let loss = self.usd.unsigned_abs();
                let s = to_shares_ceil(loss, rate)?.min(held);
                let cleared = to_usd_floor(s, rate)?.min(loss);
                out.shares_debited = s;
                out.usd_cleared = cleared;
                // Rounding up takes at most one share unit more than the
                // loss is worth; its value stays with the pool.
                out.dust_usd = to_usd_floor(s, rate)? - cleared;
                Bucket {
                    shares: signed(held - s)?,
                    usd: self
                        .usd
                        .checked_add(signed(cleared)?)
                        .ok_or_else(overflow)?,
                }
            }
            core::cmp::Ordering::Greater => {
                let credit = self.usd.unsigned_abs();
                let s = to_shares_floor(credit, rate)?;
                out.shares_credited = s;
                out.dust_usd = credit - to_usd_floor(s, rate)?.min(credit);
                Bucket {
                    shares: signed(held.checked_add(s).ok_or_else(overflow)?)?,
                    usd: 0,
                }
            }
        };
        Ok((bucket, out))
    }
}

/// The value `trader_loss` reads for a bucket: its view at `rate`; without
/// a rate (a Broken reading) the USD part when it is a loss, else the shares
/// (positive whatever the rate, so carry is netted as the par balance did).
/// A bucket that holds shares beside a loss is then counted at its loss, the
/// conservative side.
pub fn loss_view(bucket: &Bucket, rate: Option<u64>) -> Result<i128> {
    let b = bucket.check()?;
    match rate {
        Some(r) => b.view(r),
        None if b.usd < 0 => Ok(b.usd),
        None => Ok(b.shares),
    }
}

/// The share units a deposit must bring to clear a USD loss of `loss` (cash
/// units) when the bucket already holds `held` shares: `ceil(loss / R)`
/// less what is held, never below 0. Without a rate (Broken) the shares
/// count one per USD unit, the trader's side (a larger exemption only lets
/// a deposit that clears less through).
pub fn shares_to_clear(loss: u128, held: u128, rate: Option<u64>) -> Result<u128> {
    let need = match rate {
        Some(r) => to_shares_ceil(loss, r)?,
        None => loss,
    };
    Ok(need.saturating_sub(held))
}

/// The USD value of `shares` share units at `rate`, rounded down.
pub fn shares_value(shares: u128, rate: u64) -> Result<u128> {
    to_usd_floor(shares, rate)
}

/// `x / R` rounded up for a signed USD amount (cash units): the shares that
/// back a USD claim. A negative amount (an over-recorded loss) gives the
/// negative of `floor(|x| / R)`, which is still `ceil` of the signed value.
fn usd_claim_to_shares(x: i128, rate: u64) -> Result<i128> {
    // The identity at par, for every value (`i128::MIN` has no positive
    // counterpart to convert).
    if rate == PAR {
        return Ok(x);
    }
    if x >= 0 {
        signed(to_shares_ceil(x.unsigned_abs(), rate)?)
    } else {
        Ok(-signed(to_shares_floor(x.unsigned_abs(), rate)?)?)
    }
}

/// The custody the pool may count: the mirror less the fee reserve, in
/// share units; `None` when the reserve is above the mirror.
fn backing(mirror_atoms: u64, reserve_atoms: u64) -> Result<Option<i128>> {
    let Some(free) = mirror_atoms.checked_sub(reserve_atoms) else {
        return Ok(None);
    };
    i128::from(free)
        .checked_mul(BASE_SCALE)
        .map(Some)
        .ok_or_else(overflow)
}

/// The pool's aggregates the custody checks read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PoolTotals {
    /// Σ shares (cash-scale units).
    pub shares: i128,
    /// Σ USD cash (cash units; ≤ 0 once every bucket is normalised).
    pub usd: i128,
    /// Σ sub-unit carry (USD, 1e-18).
    pub carry: i128,
}

/// Every claim on custody, in share units: the shares, plus the positive
/// USD balances (aggregate USD with the recorded losses netted back out)
/// and positive carry rounded up, converted at `rate` rounding up. Negative
/// aggregate carry is not netted against the claims (the conservative
/// direction). At par this is today's sum of positive cash balances.
pub fn claims(totals: PoolTotals, pending_loss_total: u128, rate: u64) -> Result<i128> {
    let carry = totals.carry.max(0);
    let carry_up = carry / BASE_SCALE + i128::from(carry % BASE_SCALE != 0);
    let usd = totals
        .usd
        .checked_add(signed(pending_loss_total)?)
        .and_then(|v| v.checked_add(carry_up))
        .ok_or_else(overflow)?;
    totals
        .shares
        .checked_add(usd_claim_to_shares(usd, rate)?)
        .ok_or_else(overflow)
}

/// The share units the pool can still pay the head of the pending-gain
/// queue: the backing less every claim and the open copy-slice residual,
/// both converted rounding up; never below zero. A reserve above the mirror
/// leaves nothing free.
pub fn free_shares(
    mirror_atoms: u64,
    reserve_atoms: u64,
    totals: PoolTotals,
    pending_loss_total: u128,
    open_residual: u128,
    rate: u64,
) -> Result<u128> {
    let Some(backing) = backing(mirror_atoms, reserve_atoms)? else {
        return Ok(0);
    };
    let residual = signed(to_shares_ceil(open_residual, rate)?)?;
    let free = backing
        .checked_sub(claims(totals, pending_loss_total, rate)?)
        .and_then(|v| v.checked_sub(residual))
        .ok_or_else(overflow)?;
    unsigned(free.max(0))
}

/// The solvency floor: the backing still covers every claim, in shares
/// (`SettlementError::SolvencyFloor`).
pub fn require_floor(
    mirror_atoms: u64,
    reserve_atoms: u64,
    totals: PoolTotals,
    pending_loss_total: u128,
    rate: u64,
) -> Result<()> {
    let Some(backing) = backing(mirror_atoms, reserve_atoms)? else {
        return err!(SettlementError::SolvencyFloor);
    };
    require!(
        backing >= claims(totals, pending_loss_total, rate)?,
        SettlementError::SolvencyFloor
    );
    Ok(())
}

/// Whole share atoms a closing copy slice may book to the fee reserve: the
/// candidate residual (`closed_residual + slice_residual`, USD cash units)
/// converted rounding down, at most the custody slack (backing less every
/// claim, every queued pending gain and the other slices' residual, each
/// converted rounding up), rounded down to whole atoms. At par this is
/// `min(candidate, slack) / BASE_SCALE`.
#[allow(clippy::too_many_arguments)]
pub fn residual_bookable(
    mirror_atoms: u64,
    reserve_atoms: u64,
    totals: PoolTotals,
    pending_loss_total: u128,
    pending_gain_total: u128,
    open_residual: u128,
    closed_residual: u128,
    slice_residual: u128,
    rate: u64,
) -> Result<u64> {
    let candidate = closed_residual
        .checked_add(slice_residual)
        .ok_or_else(overflow)?;
    let other = open_residual.checked_sub(candidate).ok_or_else(overflow)?;
    let Some(backing) = backing(mirror_atoms, reserve_atoms)? else {
        return Ok(0);
    };
    let gains = signed(to_shares_ceil(pending_gain_total, rate)?)?;
    let others = signed(to_shares_ceil(other, rate)?)?;
    let slack = backing
        .checked_sub(claims(totals, pending_loss_total, rate)?)
        .and_then(|v| v.checked_sub(gains))
        .and_then(|v| v.checked_sub(others))
        .ok_or_else(overflow)?;
    let covered = to_shares_floor(candidate, rate)?.min(unsigned(slack.max(0))?);
    u64::try_from(covered / BASE_SCALE.unsigned_abs()).map_err(|_| overflow())
}

/// The USD (cash units) a residual booking of `atoms` whole share atoms
/// consumes: their value at `rate` rounded down, at most `candidate` (the
/// residual the booking was drawn from). Rounding down leaves the sub-unit
/// remainder in the residual, still held from gain payments, so a ledger
/// reduced by it never releases value the booked atoms did not take. At par
/// it is `atoms × BASE_SCALE`.
pub fn residual_booked_usd(atoms: u64, candidate: u128, rate: u64) -> Result<u128> {
    let units = u128::from(atoms).checked_mul(ATOM).ok_or_else(overflow)?;
    Ok(to_usd_floor(units, rate)?.min(candidate))
}

/// The sUSDaf shares (share units) a chunk's change of a slice's residual,
/// `delta` (cash units), adds to what the slice collected, at the chunk's
/// `rate`: `floor(delta / R)` for a gain and `−ceil(−delta / R)` for a fall,
/// both against the fee reserve, so the shares a close may book never exceed
/// what the residual's legs were worth when they ran. 0 when nothing moved
/// (any rate, 0 included: a chunk without legs converts nothing).
pub fn residual_collected(delta: i128, rate: u64) -> Result<i128> {
    match delta.cmp(&0) {
        core::cmp::Ordering::Equal => Ok(0),
        core::cmp::Ordering::Greater => signed(to_shares_floor(unsigned(delta)?, rate)?),
        core::cmp::Ordering::Less => signed(to_shares_ceil(delta.unsigned_abs(), rate)?)?
            .checked_neg()
            .ok_or_else(overflow),
    }
}

/// What a close leaves of a residual after booking: `usd` cash units the
/// collected `shares` (share units) did not book. The kept residual is the
/// USD those shares still cover at `rate`, rounded down (`min(usd,
/// floor(shares × R))`), with the shares that back it, rounded up and at
/// most `shares`; the rest of `usd` is released, because no collected share
/// backs it: held, it would keep cutting what queued winners can be paid,
/// for shares the pool never received, and no close could book it. Shares
/// beyond the kept USD (after a rate rise) are not tracked: they stay free.
/// Returns `(kept_usd, kept_shares, released_usd)`.
pub fn residual_kept(usd: u128, shares: u128, rate: u64) -> Result<(u128, u128, u128)> {
    let kept = usd.min(to_usd_floor(shares, rate)?);
    let kept_shares = shares.min(to_shares_ceil(kept, rate)?);
    Ok((kept, kept_shares, usd - kept))
}

/// Whole share atoms a USD fee (cash units) costs: `ceil(fee / R)` rounded
/// up to a whole atom, against the trader. The trader's shares are debited
/// these atoms (`× BASE_SCALE` share units) and the fee reserve receives
/// exactly the same atoms, so the reserve never books a share the trader did
/// not pay. A zero fee costs nothing; any positive fee at least one atom.
pub fn fee_atoms(fee_usd: u128, rate: u64) -> Result<u64> {
    let shares = to_shares_ceil(fee_usd, rate)?;
    let atoms = shares / ATOM + u128::from(shares % ATOM != 0);
    u64::try_from(atoms).map_err(|_| overflow())
}

/// The value (cash units) of `atoms` whole share atoms, rounded up: what a
/// USD balance (an isolated compartment) pays for a fee of those atoms.
pub fn atoms_value_ceil(atoms: u64, rate: u64) -> Result<u128> {
    to_usd_ceil(atom_units(atoms), rate)
}

/// The value (cash units) of `atoms` whole share atoms, rounded down: what a
/// USD balance receives for a rebate of those atoms.
pub fn atoms_value_floor(atoms: u64, rate: u64) -> Result<u128> {
    to_usd_floor(atom_units(atoms), rate)
}

/// Whole share atoms a maker rebate of `rebate_usd` (cash units) pays out of
/// the fee reserve: `floor(rebate / R)` rounded down to whole atoms, against
/// the maker. At par a whole-atom rebate pays itself.
pub fn rebate_atoms(rebate_usd: u128, rate: u64) -> Result<u64> {
    u64::try_from(to_shares_floor(rebate_usd, rate)? / ATOM).map_err(|_| overflow())
}

/// The whole USD atoms of a fee (cash units, a multiple of `BASE_SCALE`)
/// that `atoms` whole share atoms can pay at `rate`: the most `p` with
/// `fee_atoms(p, R) <= atoms`, i.e. `floor(atoms × R)` USD atoms.
pub fn payable_usd(atoms: u64, rate: u64) -> Result<u128> {
    to_usd_floor(u128::from(atoms), rate)?
        .checked_mul(ATOM)
        .ok_or_else(overflow)
}

/// The whole share atoms a USD balance holding `units` (cash units) can pay
/// for a fee: the most `a` with [`atoms_value_ceil`]`(a) <= units`.
pub fn usd_spendable_atoms(units: u128, rate: u64) -> Result<u64> {
    u64::try_from(to_shares_floor(units, rate)? / ATOM).map_err(|_| overflow())
}

/// What the pool pays of a queued fee part.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FeePaid {
    /// The part of the fee cleared from the queue (cash units, whole USD
    /// atoms).
    pub usd: u128,
    /// The whole share atoms the fee reserve receives for it.
    pub atoms: u64,
}

/// A queued fee part `fee` (cash units, whole USD atoms) paid from `free`
/// free share units: all of it when `fee_atoms(fee, R)` whole atoms are
/// free, else the most whole USD atoms the free whole atoms can pay
/// ([`payable_usd`]). The reserve receives exactly `atoms`.
pub fn fee_payable(fee: u128, free: u128, rate: u64) -> Result<FeePaid> {
    let full = fee_atoms(fee, rate)?;
    let free_atoms = u64::try_from(free / ATOM).unwrap_or(u64::MAX);
    if full <= free_atoms {
        return Ok(FeePaid {
            usd: fee,
            atoms: full,
        });
    }
    let usd = payable_usd(free_atoms, rate)?.min(fee);
    Ok(FeePaid {
        usd,
        atoms: fee_atoms(usd, rate)?,
    })
}

/// What the pool pays of a queued gain.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GainPaid {
    /// The part of the gain cleared from the queue (cash units).
    pub usd: u128,
    /// The share units it costs the pool's free shares.
    pub cost: u128,
    /// What the trader's bucket receives: share units for a share bucket,
    /// cash units for a USD bucket.
    pub credit: u128,
}

/// A queued gain `gain` (cash units) paid into a share bucket from `free`
/// free share units: `s = floor(G / R)` shares when `s <= free`, and the
/// queue is reduced by `G` (the sub-unit remainder stays with the pool);
/// otherwise every free share, and the queue is reduced by the value paid,
/// `floor(s × R)`. A partial payment worth nothing pays nothing, so no share
/// leaves the pool without reducing the queue.
pub fn gain_shares(gain: u128, free: u128, rate: u64) -> Result<GainPaid> {
    let full = to_shares_floor(gain, rate)?;
    if full <= free {
        return Ok(GainPaid {
            usd: gain,
            cost: full,
            credit: full,
        });
    }
    let usd = to_usd_floor(free, rate)?;
    if usd == 0 {
        return Ok(GainPaid::default());
    }
    Ok(GainPaid {
        usd,
        cost: free,
        credit: free,
    })
}

/// A queued gain `gain` (cash units) paid into a USD bucket (an isolated
/// compartment) from `free` free share units: all of it when the shares
/// backing it, `ceil(G / R)`, are free; otherwise the value of the free
/// shares, `floor(free × R)`. The cost is the shares that back the credit,
/// rounded up.
pub fn gain_usd(gain: u128, free: u128, rate: u64) -> Result<GainPaid> {
    let cost = to_shares_ceil(gain, rate)?;
    if cost <= free {
        return Ok(GainPaid {
            usd: gain,
            cost,
            credit: gain,
        });
    }
    let usd = to_usd_floor(free, rate)?;
    Ok(GainPaid {
        usd,
        cost: to_shares_ceil(usd, rate)?,
        credit: usd,
    })
}

#[cfg(test)]
mod tests;
