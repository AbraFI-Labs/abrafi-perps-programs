//! Domain2 fees: charged in USD atoms of notional, paid in whole sUSDaf share
//! atoms at the fill's settlement rate. The fee reserve
//! (`VegaState.total_fees_collected`, share atoms) lives outside the pool's
//! balances; only fee sends to the fee wallet debit it.
//!
//! Rates are in millionths of notional (ppm). A fee rounds up and a rebate
//! rounds down, so rounding never favours a participant over the venue. The
//! conversion rounds the same way: a fee costs `ceil(fee / R)` rounded up to
//! a whole atom and the reserve receives exactly those atoms; a rebate pays
//! `floor(rebate / R)` rounded down to a whole atom out of the reserve.
use crate::{
    clearing::BASE_SCALE,
    clearing_core::{checked, ClearingError},
    instructions::settlement::settlement_phases::RatedCross,
    math::clearing_funding::FundingCashState,
    math::share_ledger,
    state::{market_rules::MarketRules, PerpMarket},
};
use anchor_lang::prelude::*;

/// Fee rates are millionths of notional.
pub(crate) const PPM_DENOMINATOR: u128 = 1_000_000;
/// Largest fee or rebate rate, 1% of notional.
pub(crate) const MAX_FEE_PPM: u16 = 10_000;

/// The rates one fill leg is charged at, resolved before staging.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FeeSchedule {
    /// The taker slot's rate, and the maker slot's under `FeeRole::Taker`.
    pub(crate) taker_ppm: u16,
    /// The maker slot's rate under `FeeRole::Maker`; negative is a rebate.
    pub(crate) maker_ppm: i16,
    /// Whether `maker_ppm` is the market's designated-maker rate.
    pub(crate) designated: bool,
}

impl FeeSchedule {
    /// The market's ordinary rates: a maker the market's rules do not list
    /// as designated (`for_maker`).
    pub(crate) fn ordinary(m: &PerpMarket) -> Self {
        Self {
            taker_ppm: m.taker_fee_ppm,
            maker_ppm: m.maker_fee_ppm,
            designated: false,
        }
    }

    /// The rates of a liquidation event's fill: the victim in the taker slot
    /// pays no taker fee, and the maker pays the market's ordinary maker fee
    /// but earns no rebate (no taker fee backs one, and the victim's cash
    /// must not pay it).
    pub(crate) fn liquidation(m: &PerpMarket) -> Self {
        Self {
            taker_ppm: 0,
            maker_ppm: m.maker_fee_ppm.max(0),
            designated: false,
        }
    }

    /// No fee on either slot: position ADL charges none.
    pub(crate) fn none() -> Self {
        Self {
            taker_ppm: 0,
            maker_ppm: 0,
            designated: false,
        }
    }

    /// The rates of a leg whose maker slot belongs to `maker_trader_account`:
    /// the designated rate when the market's rules list that account, else
    /// the ordinary maker rate. The taker rate never changes, so a designated
    /// maker that takes liquidity pays the taker fee and earns no rebate.
    pub(crate) fn for_maker(
        m: &PerpMarket,
        rules: &MarketRules,
        maker_trader_account: &Pubkey,
    ) -> Self {
        if rules.designated_maker(maker_trader_account).is_some() {
            Self {
                taker_ppm: m.taker_fee_ppm,
                maker_ppm: rules.dmm_maker_fee_ppm,
                designated: true,
            }
        } else {
            Self::ordinary(m)
        }
    }
}

/// Every rate at most 1% and a maker rebate never above the taker fee, so a
/// rebate is always backed by the same leg's taker fee.
pub(crate) fn policy(s: &FeeSchedule) -> Result<()> {
    let max = i32::from(MAX_FEE_PPM);
    require!(
        s.taker_ppm <= MAX_FEE_PPM
            && (-max..=max).contains(&i32::from(s.maker_ppm))
            && (s.maker_ppm >= 0 || i32::from(s.taker_ppm) >= -i32::from(s.maker_ppm)),
        ClearingError::Unsupported
    );
    Ok(())
}

/// `size × price × ppm / (10^6 × BASE_SCALE)` atoms, rounded up when `ceil`.
fn atoms(size: u64, price: u64, ppm: u16, ceil: bool) -> Result<u64> {
    let n = u128::from(size)
        .checked_mul(u128::from(price))
        .and_then(|n| n.checked_mul(u128::from(ppm)))
        .ok_or_else(|| error!(ClearingError::Unsupported))?;
    let d = PPM_DENOMINATOR * BASE_SCALE as u128;
    let n = n / d + u128::from(ceil && n % d != 0);
    u64::try_from(n).map_err(|_| error!(ClearingError::Unsupported))
}

// Charges `amount` fee atoms (cash numerator is atoms x BASE_SCALE); refuses with Health
// rather than let the charged cash (cross cash or an isolated opening) go below zero.
// The par oracle's debit (`stage`).
#[cfg(test)]
fn debit(c: &mut FundingCashState, amount: u64) -> Result<()> {
    if amount == 0 {
        return Ok(());
    }
    let delta = checked(i128::from(amount).checked_mul(BASE_SCALE))?;
    let exact =
        checked(checked(c.cash_numerator.checked_mul(BASE_SCALE))?.checked_add(c.remainder))?;
    require!(
        exact >= checked(delta.checked_mul(BASE_SCALE))?,
        ClearingError::Health
    );
    c.cash_numerator = checked(c.cash_numerator.checked_sub(delta))?;
    Ok(())
}

/// The single-price fee staging `stage_at_par` must equal at one price
/// with the maker role (its test oracle).
#[cfg(test)]
pub(crate) fn stage(
    m: &PerpMarket,
    size: u64,
    price: u64,
    maker: &mut FundingCashState,
    taker: &mut FundingCashState,
    maker_opening: Option<&mut FundingCashState>,
    taker_opening: Option<&mut FundingCashState>,
    aggregate: &mut i128,
    reserve: u64,
    backing: u64,
) -> Result<u64> {
    let s = FeeSchedule::ordinary(m);
    policy(&s)?;
    let tf = atoms(size, price, s.taker_ppm, true)?;
    let mf = atoms(size, price, s.maker_ppm.unsigned_abs(), s.maker_ppm >= 0)?;
    // Debit before any rebate; no unsupported credit or old reserve subsidy.
    // Only a fresh isolated opening can nominate unrestricted cash. Debit
    // native atoms without normalizing carry; aggregate C counts the charge
    // exactly once regardless of its source. Rebates belong to selected cash.
    debit(taker_opening.unwrap_or(taker), tf)?;
    let net = if s.maker_ppm < 0 {
        require!(mf <= tf, ClearingError::Unsupported);
        maker.cash_numerator = checked(
            maker
                .cash_numerator
                .checked_add(checked(i128::from(mf).checked_mul(BASE_SCALE))?),
        )?;
        tf - mf
    } else {
        debit(maker_opening.unwrap_or(maker), mf)?;
        tf.checked_add(mf)
            .ok_or_else(|| error!(ClearingError::Unsupported))?
    };
    let next = reserve
        .checked_add(net)
        .ok_or_else(|| error!(ClearingError::Unsupported))?;
    require!(next <= backing, ClearingError::Health);
    *aggregate = checked(aggregate.checked_sub(checked(i128::from(net).checked_mul(BASE_SCALE))?))?;
    Ok(next)
}

/// How a leg's maker slot is charged: as the resting maker it is (maker fee or
/// rebate), or as a second taker when both parties take liquidity, as in an
/// internal cross of two copy participants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FeeRole {
    Maker,
    Taker,
}

/// One leg's fee atoms per slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SlotFees {
    /// The taker slot's fee.
    pub(crate) taker_slot: u64,
    /// The maker slot's fee, or its rebate when `maker_rebate`.
    pub(crate) maker_slot: u64,
    pub(crate) maker_rebate: bool,
}

/// The taker-slot fee at `taker_price` and the maker slot's charge at
/// `maker_price`: its maker fee, or its rebate, under `FeeRole::Maker`; the
/// taker fee and never a rebate under `FeeRole::Taker`. A fee rounds up and a
/// rebate rounds down, so rounding never favours a participant over the venue.
pub(crate) fn charges_priced(
    s: &FeeSchedule,
    size: u64,
    maker_price: u64,
    taker_price: u64,
    maker_fee_role: FeeRole,
) -> Result<SlotFees> {
    policy(s)?;
    let taker_slot = atoms(size, taker_price, s.taker_ppm, true)?;
    Ok(match maker_fee_role {
        FeeRole::Maker => SlotFees {
            taker_slot,
            maker_slot: atoms(
                size,
                maker_price,
                s.maker_ppm.unsigned_abs(),
                s.maker_ppm >= 0,
            )?,
            maker_rebate: s.maker_ppm < 0,
        },
        FeeRole::Taker => SlotFees {
            taker_slot,
            maker_slot: atoms(size, maker_price, s.taker_ppm, true)?,
            maker_rebate: false,
        },
    })
}

/// Where one slot's fee is paid from, or its rebate paid into.
pub(crate) enum FeeCash<'a> {
    /// A side's cross balance: sUSDaf shares, side `0` (maker) or `1`
    /// (taker) of the fill's `RatedCross`.
    Cross(usize, &'a mut FundingCashState),
    /// An isolated compartment's cash, held in USD.
    Usd(&'a mut FundingCashState),
}

impl FeeCash<'_> {
    /// The whole share atoms this cash can pay for a fee: a cross balance's
    /// spendable atoms with its carry; a compartment's USD (carry included,
    /// rounded down) as atoms whose value rounded up it covers.
    pub(crate) fn spendable_atoms(
        &mut self,
        rated: &mut RatedCross,
        total: &mut i128,
    ) -> Result<u64> {
        match self {
            Self::Cross(i, c) => rated.spendable_atoms(*i, c, total),
            Self::Usd(c) => {
                let exact = checked(
                    checked(c.cash_numerator.checked_mul(BASE_SCALE))?.checked_add(c.remainder),
                )?;
                let units = exact.max(0).unsigned_abs() / share_ledger::ATOM;
                share_ledger::usd_spendable_atoms(units, rated.rate)
            }
        }
    }

    /// Pays `atoms` whole share atoms (a fee): a cross balance's shares, or
    /// a compartment's USD value of them rounded up. More than the cash can
    /// pay is refused (`ClearingError::Health`) rather than let it go below
    /// zero.
    fn pay(&mut self, atoms: u64, rated: &mut RatedCross, total: &mut i128) -> Result<()> {
        if atoms == 0 {
            return Ok(());
        }
        match self {
            Self::Cross(i, c) => rated.pay_atoms(*i, atoms, c, total),
            Self::Usd(c) => {
                let v = i128::try_from(share_ledger::atoms_value_ceil(atoms, rated.rate)?)
                    .map_err(|_| error!(ClearingError::Unsupported))?;
                let exact = checked(
                    checked(c.cash_numerator.checked_mul(BASE_SCALE))?.checked_add(c.remainder),
                )?;
                require!(
                    exact >= checked(v.checked_mul(BASE_SCALE))?,
                    ClearingError::Health
                );
                c.cash_numerator = checked(c.cash_numerator.checked_sub(v))?;
                *total = checked(total.checked_sub(v))?;
                Ok(())
            }
        }
    }

    /// Receives `atoms` whole share atoms (a rebate): as shares into a
    /// cross balance, or their value rounded down into a compartment.
    fn receive(&mut self, atoms: u64, rated: &mut RatedCross, total: &mut i128) -> Result<()> {
        if atoms == 0 {
            return Ok(());
        }
        match self {
            Self::Cross(i, c) => rated.credit(
                *i,
                u128::from(atoms)
                    .checked_mul(share_ledger::ATOM)
                    .ok_or_else(|| error!(ClearingError::Unsupported))?,
                c,
                total,
            ),
            Self::Usd(c) => {
                let v = i128::try_from(share_ledger::atoms_value_floor(atoms, rated.rate)?)
                    .map_err(|_| error!(ClearingError::Unsupported))?;
                c.cash_numerator = checked(c.cash_numerator.checked_add(v))?;
                *total = checked(total.checked_add(v))?;
                Ok(())
            }
        }
    }
}

/// What a leg's fee staging booked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct StagedFees {
    /// The fee reserve after the leg (share atoms).
    pub(crate) reserve: u64,
    /// The whole share atoms each slot paid into the reserve; the maker
    /// slot's are the rebate atoms paid out of it when the leg has a rebate.
    pub(crate) atoms: [u64; 2],
}

/// Charges one leg's fees at the fill's rate, except that `defer[0]` (maker)
/// and `defer[1]` (taker) USD atoms of them are neither paid nor booked: the
/// settlement phases keep them inside the payer's queued gain, to be booked
/// when the gain is paid. Each slot pays `fee_atoms(fee − deferred, R)` whole
/// share atoms from its opening cash when it opens an isolated position, else
/// from its settled cash; the reserve receives exactly those atoms. A maker
/// rebate is never deferred: the maker's settled cash receives
/// `rebate_atoms(rebate, R)` out of the reserve, and the taker may defer only
/// its fee net of the rebate, so the rebate is always backed by atoms the
/// taker paid in this leg. `prices[0]` prices the maker slot and `prices[1]`
/// the taker slot; the maker slot is charged per `maker_fee_role`
/// (`charges_priced`). The reserve may not pass `backing`
/// (`ClearingError::Health`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn stage_in_shares(
    s: &FeeSchedule,
    size: u64,
    prices: [u64; 2],
    maker_fee_role: FeeRole,
    mut maker: FeeCash,
    mut taker: FeeCash,
    maker_opening: Option<FeeCash>,
    taker_opening: Option<FeeCash>,
    rated: &mut RatedCross,
    total: &mut i128,
    reserve: u64,
    backing: u64,
    defer: [u64; 2],
) -> Result<StagedFees> {
    let unsupported = || error!(ClearingError::Unsupported);
    let SlotFees {
        taker_slot: tf,
        maker_slot: mf,
        maker_rebate: rebate,
    } = charges_priced(s, size, prices[0], prices[1], maker_fee_role)?;
    let usd = |atoms: u64| u128::from(atoms) * share_ledger::ATOM;
    let rate = rated.rate;
    let taker_atoms =
        share_ledger::fee_atoms(usd(tf.checked_sub(defer[1]).ok_or_else(unsupported)?), rate)?;
    // Same order and refusals as before the fees moved to shares: the taker
    // slot first, then the maker slot's rebate or fee.
    match taker_opening {
        Some(mut c) => c.pay(taker_atoms, rated, total)?,
        None => taker.pay(taker_atoms, rated, total)?,
    }
    let (maker_atoms, booked) = if rebate {
        require!(
            mf <= tf && defer[0] == 0 && defer[1] <= tf - mf,
            ClearingError::Unsupported
        );
        let r = share_ledger::rebate_atoms(usd(mf), rate)?;
        maker.receive(r, rated, total)?;
        // The taker paid for at least `tf − defer[1] ≥ mf` USD atoms, so its
        // atoms cover the rebate's.
        (r, taker_atoms.checked_sub(r).ok_or_else(unsupported)?)
    } else {
        let m =
            share_ledger::fee_atoms(usd(mf.checked_sub(defer[0]).ok_or_else(unsupported)?), rate)?;
        match maker_opening {
            Some(mut c) => c.pay(m, rated, total)?,
            None => maker.pay(m, rated, total)?,
        }
        (m, taker_atoms.checked_add(m).ok_or_else(unsupported)?)
    };
    let next = reserve.checked_add(booked).ok_or_else(unsupported)?;
    require!(next <= backing, ClearingError::Health);
    Ok(StagedFees {
        reserve: next,
        atoms: [maker_atoms, taker_atoms],
    })
}

/// `stage_in_shares` at par on USD cash, as the fee staging was before
/// the fees moved to shares (its tests' entry point): at par a whole-atom
/// fee costs itself and the reserve receives the same atoms.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn stage_at_par(
    s: &FeeSchedule,
    size: u64,
    prices: [u64; 2],
    maker_fee_role: FeeRole,
    maker: &mut FundingCashState,
    taker: &mut FundingCashState,
    maker_opening: Option<&mut FundingCashState>,
    taker_opening: Option<&mut FundingCashState>,
    aggregate: &mut i128,
    reserve: u64,
    backing: u64,
    defer: [u64; 2],
) -> Result<u64> {
    let mut rated = RatedCross::at(share_ledger::PAR);
    stage_in_shares(
        s,
        size,
        prices,
        maker_fee_role,
        FeeCash::Usd(maker),
        FeeCash::Usd(taker),
        maker_opening.map(FeeCash::Usd),
        taker_opening.map(FeeCash::Usd),
        &mut rated,
        aggregate,
        reserve,
        backing,
        defer,
    )
    .map(|f| f.reserve)
}

#[cfg(test)]
mod tests;
