//! Exact version-three compartment metadata and value-preserving transfers.
use crate::constants::FUNDING_COMPARTMENT_SEED;
use crate::state::funding::FundingCompartmentCarry;
use crate::{clearing_core::*, math::clearing_funding::*, state::funding::FundingPortfolio};
use anchor_lang::prelude::*;
const S: i128 = 1_000_000;
#[inline(never)]
pub(crate) fn load(
    ai: &AccountInfo,
    p: &FundingPortfolio,
    key: Pubkey,
    writable: bool,
) -> Result<Option<Box<FundingCompartmentCarry>>> {
    load_with(ai, p, key, Some(writable))
}

/// For a reader that never writes the companion: its transaction-level
/// writability is not checked, since an earlier instruction in the same
/// transaction (a compartment fill or a liquidation step) may write it.
#[inline(never)]
pub(crate) fn load_read(
    ai: &AccountInfo,
    p: &FundingPortfolio,
    key: Pubkey,
) -> Result<Option<Box<FundingCompartmentCarry>>> {
    load_with(ai, p, key, None)
}

// A version-2 portfolio must pass the uncreated canonical companion address; version 3
// must pass the program-owned companion bound to this portfolio, pool and epoch.
fn load_with(
    ai: &AccountInfo,
    p: &FundingPortfolio,
    key: Pubkey,
    writable: Option<bool>,
) -> Result<Option<Box<FundingCompartmentCarry>>> {
    let (canonical, bump) =
        Pubkey::find_program_address(&[FUNDING_COMPARTMENT_SEED, key.as_ref()], &crate::ID);
    require!(
        ai.key() == canonical && !ai.executable && !ai.is_signer,
        ClearingError::Binding
    );
    if p.version == 2 {
        require!(
            *ai.owner == anchor_lang::system_program::ID
                && ai.data_len() == 0
                && (writable.is_none() || !ai.is_writable),
            ClearingError::Binding
        );
        return Ok(None);
    }
    require!(
        p.version == 3
            && *ai.owner == crate::ID
            && ai.data_len() == 243
            && writable.map_or(true, |w| ai.is_writable == w),
        ClearingError::Binding
    );
    let c = FundingCompartmentCarry::try_deserialize(&mut ai.try_borrow_data()?.as_ref())?;
    require!(
        c.version == 1
            && c.units == 1
            && c.epoch == p.epoch
            && c.pool == p.state.pool
            && c.trader_account == p.state.trader_account
            && c.portfolio == key
            && c.bump == bump,
        ClearingError::Binding
    );
    validate(p, &c)?;
    Ok(Some(Box::new(c)))
}

// Each isolated carry is a sub-unit remainder (|carry| < S) and is zero for every empty
// or cross-margined slot, so no value can hide in an unused carry.
pub(crate) fn validate(p: &FundingPortfolio, c: &FundingCompartmentCarry) -> Result<()> {
    validate_portfolio(&p.state)?;
    require!(
        p.entries[usize::from(p.state.position_count)..]
            .iter()
            .all(|x| *x == 0),
        ClearingError::Binding
    );
    for i in 0..8 {
        require!(
            c.isolated_carry[i].unsigned_abs() < S as u128,
            ClearingError::Binding
        );
        if i >= usize::from(p.state.position_count) || p.state.position_margin_modes[i] == 0 {
            require!(c.isolated_carry[i] == 0, ClearingError::Binding);
        }
    }
    Ok(())
}

pub(crate) fn store(ai: &AccountInfo, c: &Option<Box<FundingCompartmentCarry>>) -> Result<()> {
    if let Some(c) = c {
        c.try_serialize(&mut &mut ai.try_borrow_mut_data()?[..])?;
    }
    Ok(())
}

pub(crate) fn exact(c: FundingCashState) -> Result<i128> {
    checked(checked(c.cash_numerator.checked_mul(S))?.checked_add(c.remainder))
}

fn split(v: i128) -> FundingCashState {
    FundingCashState {
        cash_numerator: v / S,
        remainder: v % S,
    }
}

fn transfer(
    a: FundingCashState,
    b: FundingCashState,
    t: i128,
) -> Result<(FundingCashState, FundingCashState)> {
    require!(t >= 0, ClearingError::Binding);
    Ok((
        split(checked(exact(a)?.checked_sub(t))?),
        split(checked(exact(b)?.checked_add(t))?),
    ))
}

fn release(a: i128, b: i128, d: i128) -> Result<i128> {
    crate::clearing_core::proportional_release(a, b, d)
}

fn abs(x: i128) -> Result<i128> {
    checked(x.checked_abs())
}

fn scaled(x: i128) -> Result<i128> {
    checked(x.checked_mul(S))
}

fn margin(q: i128, p: u64, b: u16) -> Result<i128> {
    Ok(checked(
        checked(checked(abs(q)?.checked_mul(i128::from(p)))?.checked_mul(i128::from(b)))?
            .checked_add(9999),
    )? / 10000)
}

fn pnl(p: PositionEntry, m: u64) -> Result<i128> {
    scaled(checked(
        checked(p.quantity.checked_mul(i128::from(m)))?.checked_sub(p.basis_numerator),
    )?)
}

pub(crate) fn slot(p: &FundingPortfolio, k: Pubkey) -> Option<usize> {
    p.state.positions[..usize::from(p.state.position_count)]
        .iter()
        .position(|x| x.market == k)
}

pub(crate) fn selected(
    p: &FundingPortfolio,
    c: &Option<Box<FundingCompartmentCarry>>,
    k: Pubkey,
    cross: FundingCashState,
    mode: u8,
) -> Result<FundingCashState> {
    selected_version(p, c, k, cross, mode)
}

// The cash a fill draws on: cross cash, or the market's own isolated cash (zero for a new
// isolated position). An open position cannot switch margin mode mid-life.
fn selected_version(
    p: &FundingPortfolio,
    c: &Option<Box<FundingCompartmentCarry>>,
    k: Pubkey,
    cross: FundingCashState,
    mode: u8,
) -> Result<FundingCashState> {
    require!(
        mode <= 1 && (mode == 0 || p.version == 3),
        ClearingError::Unsupported
    );
    if let Some(i) = slot(p, k) {
        require!(
            p.state.position_margin_modes[i] == mode,
            ClearingError::ModeMismatch
        );
        if mode == 1 {
            return Ok(FundingCashState {
                cash_numerator: p.state.isolated_cash_numerators[i],
                remainder: c
                    .as_ref()
                    .ok_or_else(|| error!(ClearingError::Binding))?
                    .isolated_carry[i],
            });
        }
    }
    Ok(if mode == 0 {
        cross
    } else {
        FundingCashState {
            cash_numerator: 0,
            remainder: 0,
        }
    })
}

#[derive(Clone, Copy)]
pub(crate) struct Leg {
    pub cross: FundingCashState,
    pub isolated: FundingCashState,
    pub position: PositionEntry,
    pub mode: u8,
    pub floor: u16,
    pub increase: bool,
    pub entry: i128,
    pub allocation_exact: i128,
    pub release_exact: i128,
}

// Isolated legs only (cross legs move nothing): close or flip releases all isolated cash
// (refused if negative); an increase moves max(IM at execution, IM at mark - immediate profit)
// on the added size from cross; a reduction releases the smaller of the closed share and the
// excess over initial margin. Cross and isolated deltas must net to zero.
#[inline(never)]
pub(crate) fn stage(
    p: &FundingPortfolio,
    c: &Option<Box<FundingCompartmentCarry>>,
    cross: FundingCashState,
    old: PositionEntry,
    new: PositionEntry,
    selected_after: FundingCashState,
    mode: u8,
    bps: u16,
    m: TrustedMarket,
    execution: u64,
    f: i128,
    totals: &mut FundingTotals,
) -> Result<Leg> {
    stage_version(
        p,
        c,
        cross,
        old,
        new,
        selected_after,
        mode,
        bps,
        m,
        execution,
        f,
        totals,
    )
}

#[inline(never)]
fn stage_version(
    p: &FundingPortfolio,
    c: &Option<Box<FundingCompartmentCarry>>,
    cross: FundingCashState,
    old: PositionEntry,
    new: PositionEntry,
    selected_after: FundingCashState,
    mode: u8,
    bps: u16,
    m: TrustedMarket,
    execution: u64,
    f: i128,
    totals: &mut FundingTotals,
) -> Result<Leg> {
    let i = slot(p, old.market);
    let retained = i
        .map(|i| {
            if mode == 0 {
                p.state.position_initial_margin_bps[i]
            } else {
                p.state.isolated_initial_margin_bps[i]
            }
        })
        .unwrap_or(0);
    let floor = next_im_bps(old.quantity, new.quantity, retained, bps)?;
    let increase = increases(old.quantity, new.quantity)?;
    let mut l = Leg {
        cross: if mode == 0 { selected_after } else { cross },
        isolated: if mode == 1 { selected_after } else { split(0) },
        position: new,
        mode,
        floor,
        increase,
        entry: f,
        allocation_exact: 0,
        release_exact: 0,
    };
    if mode == 0 {
        return Ok(l);
    }
    let flip =
        old.quantity != 0 && new.quantity != 0 && old.quantity.signum() != new.quantity.signum();
    if old.quantity != 0 && (new.quantity == 0 || flip) {
        let v = exact(l.isolated)?;
        require!(v >= 0, ClearingError::IsolatedDefault);
        l.release_exact = v;
        (l.isolated, l.cross) = transfer(l.isolated, l.cross, v)?;
    }
    if increase {
        let rate = floor.max(m.initial_bps);
        let added = if old.quantity == 0 || flip {
            new.quantity
        } else {
            let old_cash = selected_version(p, c, old.market, cross, mode)?;
            let pending = checked(
                old.quantity
                    .checked_mul(checked(f.checked_sub(
                        p.entries[i.ok_or_else(|| error!(ClearingError::Binding))?],
                    ))?),
            )?;
            let equity = checked(
                checked(exact(old_cash)?.checked_sub(pending))?.checked_add(pnl(old, m.mark)?),
            )?;
            require!(
                equity >= scaled(margin(old.quantity, m.mark, rate)?)?,
                ClearingError::Health
            );
            checked(new.quantity.checked_sub(old.quantity))?
        };
        let profit = checked(added.checked_mul(i128::from(m.mark) - i128::from(execution)))?;
        let d = scaled(
            margin(added, execution, rate)?
                .max(checked(margin(added, m.mark, rate)?.checked_sub(profit))?),
        )?;
        require!(exact(l.cross)? >= d, ClearingError::Health);
        l.allocation_exact = d;
        (l.cross, l.isolated) = transfer(l.cross, l.isolated, d)?;
    } else if new.quantity != 0 {
        let v = exact(l.isolated)?;
        let closed = checked(abs(old.quantity)?.checked_sub(abs(new.quantity)?))?;
        let proportion = release(v.max(0), closed, abs(old.quantity)?)?;
        let equity = checked(v.checked_add(pnl(new, m.mark)?))?;
        let excess = checked(equity.checked_sub(scaled(margin(
            new.quantity,
            m.mark,
            floor.max(m.initial_bps),
        )?)?))?
        .max(0);
        l.release_exact = proportion.min(excess);
        (l.isolated, l.cross) = transfer(l.isolated, l.cross, l.release_exact)?;
    }
    // Kernel already counted selected cash; only transfer component deltas belong here.
    let dc = checked(
        checked(l.cross.cash_numerator.checked_sub(cross.cash_numerator))?.checked_add(checked(
            l.isolated
                .cash_numerator
                .checked_sub(selected_after.cash_numerator),
        )?),
    )?;
    let dr = checked(
        checked(l.cross.remainder.checked_sub(cross.remainder))?.checked_add(checked(
            l.isolated.remainder.checked_sub(selected_after.remainder),
        )?),
    )?;
    require!(
        checked(scaled(dc)?.checked_add(dr))? == 0,
        ClearingError::Binding
    );
    totals.cash_numerator = checked(totals.cash_numerator.checked_add(dc))?;
    totals.remainder = checked(totals.remainder.checked_add(dr))?;
    Ok(l)
}

// Cross positions share cross cash and all need initial margin when the fill increases
// exposure; each isolated position must cover its own requirement from its own cash.
#[inline(never)]
pub(crate) fn health(
    p: &FundingPortfolio,
    c: &Option<Box<FundingCompartmentCarry>>,
    l: Leg,
    markets: &[TrustedMarket],
    indices: &[(Pubkey, i128)],
) -> Result<LocalHealth> {
    let mut cross = exact(l.cross)?;
    let mut required = 0i128;
    let mut entry_notional = 0i128;
    let mut found = false;
    for n in 0..=usize::from(p.state.position_count) {
        let (x, mode, floor, cash, entry, inc) = if n == usize::from(p.state.position_count) {
            if found || l.position.quantity == 0 {
                continue;
            }
            require!(n < 8, ClearingError::Capacity);
            (l.position, l.mode, l.floor, l.isolated, l.entry, l.increase)
        } else if p.state.positions[n].market == l.position.market {
            found = true;
            (l.position, l.mode, l.floor, l.isolated, l.entry, l.increase)
        } else {
            let mode = p.state.position_margin_modes[n];
            (
                p.state.positions[n],
                mode,
                if mode == 0 {
                    p.state.position_initial_margin_bps[n]
                } else {
                    p.state.isolated_initial_margin_bps[n]
                },
                FundingCashState {
                    cash_numerator: p.state.isolated_cash_numerators[n],
                    remainder: if mode == 1 {
                        c.as_ref()
                            .ok_or_else(|| error!(ClearingError::Binding))?
                            .isolated_carry[n]
                    } else {
                        0
                    },
                },
                p.entries[n],
                false,
            )
        };
        if x.quantity == 0 {
            continue;
        }
        let m = markets
            .iter()
            .find(|m| m.key == x.market)
            .ok_or_else(|| error!(ClearingError::Dependencies))?;
        let f = indices
            .iter()
            .find(|(k, _)| *k == x.market)
            .ok_or_else(|| error!(ClearingError::Dependencies))?
            .1;
        let delta = checked(pnl(x, m.mark)?.checked_sub(checked(
            x.quantity.checked_mul(checked(f.checked_sub(entry))?),
        )?))?;
        entry_notional = checked(entry_notional.checked_add(abs(x.basis_numerator)?))?;
        let need = scaled(margin(
            x.quantity,
            m.mark,
            if if mode == 0 { l.increase } else { inc } {
                floor.max(m.initial_bps)
            } else {
                m.maintenance_bps
            },
        )?)?;
        if mode == 0 {
            cross = checked(cross.checked_add(delta))?;
            required = checked(required.checked_add(need))?;
        } else {
            require!(
                checked(exact(cash)?.checked_add(delta))? >= need,
                ClearingError::Health
            );
        }
    }
    require!(cross >= required, ClearingError::Health);
    Ok(LocalHealth {
        entry_notional,
        ..LocalHealth::default()
    })
}

// Mirrors `commit_position`'s swap-remove on close, moving the last slot's funding entry
// and isolated carry into the freed slot so the parallel arrays stay aligned.
pub(crate) fn commit(
    p: &mut FundingPortfolio,
    c: &mut Option<Box<FundingCompartmentCarry>>,
    l: Leg,
) {
    let index = slot(p, l.position.market);
    let n = usize::from(p.state.position_count);
    if let Some(i) = index {
        if l.position.quantity == 0 {
            p.entries[i] = p.entries[n - 1];
            p.entries[n - 1] = 0;
            if let Some(c) = c {
                c.isolated_carry[i] = c.isolated_carry[n - 1];
                c.isolated_carry[n - 1] = 0;
            }
        } else {
            p.entries[i] = l.entry;
        }
    } else if l.position.quantity != 0 {
        p.entries[n] = l.entry;
    }
    commit_position(
        &mut p.state,
        l.position,
        if l.mode == 0 { l.floor } else { 0 },
    );
    if let Some(i) = slot(p, l.position.market) {
        p.state.position_margin_modes[i] = l.mode;
        p.state.isolated_cash_numerators[i] = l.isolated.cash_numerator;
        p.state.isolated_initial_margin_bps[i] = if l.mode == 1 { l.floor } else { 0 };
        if let Some(c) = c {
            c.isolated_carry[i] = l.isolated.remainder;
        }
    }
}

#[cfg(test)]
mod tests;
