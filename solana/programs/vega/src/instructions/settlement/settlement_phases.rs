//! The three settlement phases of a pooled pair fill, applied to the kernel's
//! result before fees, staging and health.
//!
//! 1. The realised result of each side (funding sync plus realised P&L) is
//!    taken out of the cash the kernel credited. A loss stays debited: the
//!    negative part of the trader's cross cash is the pending loss. A gain
//!    first clears its own isolated compartment's debt (the compartment may
//!    not close or release below zero), then is recorded as a pending gain at
//!    the back of the queue. It pays the trader's cross pending loss first
//!    only while `policy::NET_LOSS_AGAINST_OWN_GAIN` is on.
//! 2. A pending loss is covered by the trader's shares (already debited). The
//!    remainder waits for the separate `cover_pending_loss` instruction, which
//!    borrows from the debt pool within the owner's standing borrow consent,
//!    when the pool can lend all of it and margin allows. The trader's own
//!    queued gains are not used for it while
//!    `policy::NET_LOSS_AGAINST_OWN_GAIN` is off (with it on, they are
//!    netted newest first here and in the cover).
//! 3. Pending gains are paid first in, first out from free pool shares, and
//!    only the head of the queue is ever paid: a new winner's gain is queued
//!    behind every earlier one, so it cannot jump them. A gain this side
//!    realised in this fill is paid into the bucket the fill settled, as a gain
//!    paid in full always has; an older gain is paid into cross cash, since it
//!    belongs to no compartment this fill touches. An entry's fee part is paid
//!    first, into the fee reserve.
//!
//! The fill's fee is then staged by `stage_fees`: a side that does not
//! increase its risk and whose cash cannot pay its fee leaves the unpaid part
//! inside the queue entry its gain from this fill is waiting in.
//!
//! Amounts are in cash units, USD / 10^12. Phases 1 and 2 move nothing
//! between traders, and Phase 3 pays no more than the free shares, so the
//! claims never exceed the custody mirror less the fee reserve.
//!
//! The kernel and the phases work in USD; each side's cross balance is
//! sUSDaf shares (with a USD part only for an uncovered loss). `RatedCross`
//! holds both sides' cross buckets at the fill's one settlement rate: the
//! kernel's cross cash starts at each bucket's value (`Bucket::view`), and
//! at each conversion point the USD change since the last one is applied to
//! the bucket and normalised (a loss takes `ceil(L / R)` shares, a credit
//! pays `floor(G / R)`), after which the cross cash is the new bucket's
//! value again. Gain payouts, fees and rebates move shares directly
//! (`share_ledger`'s payout and fee conversions). The pool's claims during
//! the fill are computed from these converted buckets, never from a par
//! sum, and the fill writes exactly these buckets.
use crate::{
    clearing::BASE_SCALE,
    errors::VegaError,
    instructions::settlement::clearing_funding_fees::{FeeCash, FeeRole},
    instructions::settlement::policy::NET_LOSS_AGAINST_OWN_GAIN,
    math::clearing_funding::{FundingCashState, FundingTotals},
    math::share_ledger::{self, Bucket, PoolTotals},
    state::{exact_debt, FundingSettlement, FundingSettlementLedger, PayInto},
};
use anchor_lang::prelude::*;

/// The settlement accounts of one pair fill, copied in and written back by the
/// bound fill entrypoints once the whole fill has succeeded.
pub(crate) struct PhaseState {
    pub(crate) maker: FundingSettlement,
    pub(crate) taker: FundingSettlement,
    pub(crate) ledger: FundingSettlementLedger,
    /// Custody mirror and fee reserve before this fill's fee. A fee moves the
    /// same amount out of cash and into the reserve, so it never changes the
    /// free amount. Phase 3 adds the fee parts it pays to `fees`, and the
    /// fill's own fee is staged on top of that.
    pub(crate) deposited: u64,
    pub(crate) fees: u64,
    /// The fill's settlement rate and both sides' cross buckets as last
    /// converted (set up by the kernel when it loads the cash accounts).
    pub(crate) rated: RatedCross,
    /// The ledger's next ticket before this fill: tickets from it on were
    /// issued by this fill.
    pub(crate) first_ticket: u64,
    /// Per side, the uncovered loss of the trader's isolated compartments
    /// other than this fill's market, which the fill does not change.
    pub(crate) other_loss: [u128; 2],
    /// Per side, the trader's part of the gain realised in this fill that is
    /// still pending (in the newest entry or the overflow).
    pub(crate) fresh: [u128; 2],
    /// Each side's settled bucket before the kernel ran (set by the kernel).
    pub(crate) before: [FundingCashState; 2],
    pub(crate) report: PhaseReport,
    /// Each side's non-USDaf collateral, which only the cross health checks
    /// read (values set once the fill has read the collateral accounts).
    pub(crate) collateral: crate::instructions::collateral::collateral_value::FillCollateral,
    /// Phase 3 pays no queued gain: set by a path that runs at an Alarm
    /// reading (the read is below the drop floor and may be transient), so
    /// no winner is paid more shares per dollar than at a Valid reading.
    /// Losses, fees and the trade itself still settle; the gains stay
    /// queued and are paid at the next Valid reading. False by default.
    pub(crate) hold_gains: bool,
}

impl PhaseState {
    /// A fill's phases, boxed and built in this function's own frame: a
    /// `PhaseState` built inline in a caller would take its whole size from
    /// that caller's SBF stack frame. The collateral is set by the caller.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn boxed(
        maker: &FundingSettlement,
        taker: &FundingSettlement,
        ledger: &FundingSettlementLedger,
        deposited: u64,
        fees: u64,
        rate: u64,
    ) -> Box<PhaseState> {
        Box::new(PhaseState {
            maker: maker.clone(),
            taker: taker.clone(),
            ledger: ledger.clone(),
            deposited,
            fees,
            rated: RatedCross::at(rate),
            first_ticket: ledger.next_ticket,
            other_loss: [0, 0],
            fresh: [0, 0],
            before: [FundingCashState {
                cash_numerator: 0,
                remainder: 0,
            }; 2],
            report: PhaseReport::default(),
            collateral: Default::default(),
            hold_gains: false,
        })
    }
}

/// Per side, maker first.
#[derive(Clone, Copy, Default)]
pub(crate) struct PhaseReport {
    pub(crate) pnl: [i128; 2],
    pub(crate) paid: [u128; 2],
    /// Each side's unpaid pending gain (trader parts) after Phase 3 and the
    /// fee staging, for the maintenance-margin check.
    pub(crate) gain: [u128; 2],
    /// The leg's fees as `stage_fees` charged them, which the fill reports.
    pub(crate) fees: crate::instructions::settlement::clearing_funding_fees::SlotFees,
    /// The whole share atoms each slot paid into the fee reserve (the maker
    /// slot's rebate atoms out of it when the leg has a rebate).
    pub(crate) fee_atoms: [u64; 2],
    /// The whole share atoms Phase 3 paid into the fee reserve for each
    /// side's queued fee parts.
    pub(crate) queued_fee_atoms: [u64; 2],
}

/// Both sides' cross balances during one fill, at the fill's one rate.
///
/// After every conversion, side `i`'s kernel cross cash equals
/// `view[i]`, the value of `bucket[i]` at `rate` rounded down, and the
/// kernel's total cash is the USD of every other balance plus both views.
/// So, with both sides converted, the pool's in-flight totals are
/// `shares = other_shares + Σ bucket.shares` and
/// `usd = total − Σ view + Σ bucket.usd` (`pool_totals`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct RatedCross {
    /// The fill's settlement rate (USDaf per share × 10^9).
    pub(crate) rate: u64,
    pub(crate) bucket: [Bucket; 2],
    pub(crate) view: [i128; 2],
    /// The pool's shares outside both sides' cross buckets.
    pub(crate) other_shares: i128,
    /// Share units each side's USD losses took in this fill.
    pub(crate) loss_shares: [u128; 2],
    /// Share units paid to each side for pending gain in this fill.
    pub(crate) paid_shares: [u128; 2],
    /// Whether side `i`'s settled bucket is an isolated compartment, which
    /// holds USD (its fee and rebate move USD worth the atoms).
    pub(crate) compartment: [bool; 2],
}

impl RatedCross {
    /// Nothing loaded yet, at `rate`. At par with nothing loaded, every
    /// conversion is the par split of the kernel's cash.
    pub(crate) fn at(rate: u64) -> Self {
        Self {
            rate,
            bucket: [Bucket::default(); 2],
            view: [0; 2],
            other_shares: 0,
            loss_shares: [0; 2],
            paid_shares: [0; 2],
            compartment: [false; 2],
        }
    }

    /// Loads both sides' stored cross buckets (shares beside a USD loss are
    /// accepted: a deposit leaves that while the rate is Broken) and the
    /// pool's stored totals. Returns each side's opening cross cash (its
    /// view) and the kernel's opening total cash.
    pub(crate) fn load(
        &mut self,
        stored: [Bucket; 2],
        pool: PoolTotals,
    ) -> Result<([i128; 2], i128)> {
        let mut total = pool.usd;
        let mut other = pool.shares;
        for (i, b) in stored.iter().enumerate() {
            let b = b.check()?;
            let view = b.view(self.rate)?;
            total = total
                .checked_sub(b.usd)
                .and_then(|t| t.checked_add(view))
                .ok_or_else(overflow)?;
            other = other.checked_sub(b.shares).ok_or_else(overflow)?;
            self.bucket[i] = b;
            self.view[i] = view;
        }
        self.other_shares = other;
        Ok((self.view, total))
    }

    /// Converts side `i`: the kernel's USD change of its cross cash since
    /// the last conversion is applied to its bucket and normalised at the
    /// rate; the cross cash becomes the new bucket's value and `total`
    /// follows it.
    pub(crate) fn convert(
        &mut self,
        i: usize,
        cross: &mut FundingCashState,
        total: &mut i128,
    ) -> Result<()> {
        let delta = cross
            .cash_numerator
            .checked_sub(self.view[i])
            .ok_or_else(overflow)?;
        if delta == 0 && self.bucket[i].shares.min(-self.bucket[i].usd) == 0 {
            // Nothing changed and the bucket is already split.
            return Ok(());
        }
        let (bucket, n) = self.bucket[i].apply(delta, self.rate)?;
        self.set(i, bucket, cross, total)?;
        self.loss_shares[i] = self.loss_shares[i]
            .checked_add(n.shares_debited)
            .ok_or_else(overflow)?;
        Ok(())
    }

    /// Side `i`'s bucket becomes `bucket`; its cross cash and `total`
    /// follow its value.
    fn set(
        &mut self,
        i: usize,
        bucket: Bucket,
        cross: &mut FundingCashState,
        total: &mut i128,
    ) -> Result<()> {
        let view = bucket.view(self.rate)?;
        *total = total
            .checked_add(view)
            .and_then(|t| t.checked_sub(cross.cash_numerator))
            .ok_or_else(overflow)?;
        cross.cash_numerator = view;
        self.bucket[i] = bucket;
        self.view[i] = view;
        Ok(())
    }

    /// Credits `units` share units to side `i` (a gain payout or a
    /// rebate). A USD loss beside them is absorbed at the rate.
    pub(crate) fn credit(
        &mut self,
        i: usize,
        units: u128,
        cross: &mut FundingCashState,
        total: &mut i128,
    ) -> Result<()> {
        if units == 0 {
            return Ok(());
        }
        self.convert(i, cross, total)?;
        let units = i128::try_from(units).map_err(|_| overflow())?;
        let (bucket, n) = self.bucket[i].credit_shares(units)?.normalise(self.rate)?;
        self.set(i, bucket, cross, total)?;
        self.loss_shares[i] = self.loss_shares[i]
            .checked_add(n.shares_debited)
            .ok_or_else(overflow)?;
        Ok(())
    }

    /// The whole share atoms side `i` can pay (a fee) with its cross carry.
    pub(crate) fn spendable_atoms(
        &mut self,
        i: usize,
        cross: &mut FundingCashState,
        total: &mut i128,
    ) -> Result<u64> {
        self.convert(i, cross, total)?;
        self.bucket[i].spendable_atoms(cross.remainder, self.rate)
    }

    /// Debits `atoms` whole share atoms from side `i` (a fee), at most what
    /// it can spend (`ClearingError::Health`).
    pub(crate) fn pay_atoms(
        &mut self,
        i: usize,
        atoms: u64,
        cross: &mut FundingCashState,
        total: &mut i128,
    ) -> Result<()> {
        if atoms == 0 {
            return Ok(());
        }
        require!(
            atoms <= self.spendable_atoms(i, cross, total)?,
            crate::clearing_core::ClearingError::Health
        );
        let units = i128::from(atoms)
            .checked_mul(BASE_SCALE)
            .ok_or_else(overflow)?;
        let bucket = self.bucket[i].debit_shares(units)?;
        self.set(i, bucket, cross, total)
    }

    /// Side `i`'s uncovered cross loss (whole cash units, carry included,
    /// rounded up) from its converted bucket.
    pub(crate) fn debt(&self, i: usize, carry: i128) -> Result<u128> {
        exact_debt(share_ledger::loss_view(&self.bucket[i], None)?, carry)
    }

    /// Converts both sides and returns the pool's in-flight totals.
    pub(crate) fn pool_totals(
        &mut self,
        cross: [&mut FundingCashState; 2],
        totals: &mut FundingTotals,
    ) -> Result<PoolTotals> {
        let [m, t] = cross;
        self.convert(0, m, &mut totals.cash_numerator)?;
        self.convert(1, t, &mut totals.cash_numerator)?;
        let mut shares = self.other_shares;
        let mut usd = totals.cash_numerator;
        for i in 0..2 {
            shares = shares
                .checked_add(self.bucket[i].shares)
                .ok_or_else(overflow)?;
            usd = usd
                .checked_sub(self.view[i])
                .and_then(|u| u.checked_add(self.bucket[i].usd))
                .ok_or_else(overflow)?;
        }
        Ok(PoolTotals {
            shares,
            usd,
            carry: totals.remainder,
        })
    }
}

/// One side's cash buckets: `selected` is the bucket the kernel settled (the
/// isolated compartment for an isolated leg) and `cross` the trader's cross
/// cash when that is a different bucket. A cross leg has only `selected`.
pub(crate) struct SideCash<'a> {
    pub(crate) before: FundingCashState,
    pub(crate) selected: &'a mut FundingCashState,
    pub(crate) cross: Option<&'a mut FundingCashState>,
}

impl SideCash<'_> {
    fn cross(&mut self) -> &mut FundingCashState {
        match self.cross.as_deref_mut() {
            Some(c) => c,
            None => self.selected,
        }
    }
}

fn overflow() -> Error {
    error!(VegaError::MathOverflow)
}

fn add(c: &mut FundingCashState, totals: &mut FundingTotals, amount: i128) -> Result<()> {
    c.cash_numerator = c.cash_numerator.checked_add(amount).ok_or_else(overflow)?;
    totals.cash_numerator = totals
        .cash_numerator
        .checked_add(amount)
        .ok_or_else(overflow)?;
    Ok(())
}

/// Whole cash units a bucket owes, its carry included, rounded up.
fn debt(c: &FundingCashState) -> Result<u128> {
    exact_debt(c.cash_numerator, c.remainder)
}

fn as_i128(v: u128) -> Result<i128> {
    i128::try_from(v).map_err(|_| overflow())
}

/// All three phases for both sides, kept out of the fill kernel's stack frame.
/// `isolated[i]` says whether side `i`'s settled bucket is an isolated
/// compartment, in which case `cross[i]` is that trader's cross cash. Records
/// each side's remaining pending gain in `report.gain`.
#[inline(never)]
pub(crate) fn apply(
    ph: &mut PhaseState,
    selected: [&mut FundingCashState; 2],
    cross: [&mut FundingCashState; 2],
    isolated: [bool; 2],
    totals: &mut FundingTotals,
) -> Result<()> {
    let [sm, st] = selected;
    let [cm, ct] = cross;
    ph.rated.compartment = isolated;
    let mut ms = SideCash {
        before: ph.before[0],
        selected: sm,
        cross: isolated[0].then_some(cm),
    };
    let mut ts = SideCash {
        before: ph.before[1],
        selected: st,
        cross: isolated[1].then_some(ct),
    };
    record(ph, [&mut ms, &mut ts], totals)?;
    pay(ph, [&mut ms, &mut ts], totals)?;
    ph.report.gain = [ph.maker.pending_gain()?, ph.taker.pending_gain()?];
    Ok(())
}

/// Cross cash plus the trader's unpaid pending gain, for a fill that does not
/// increase that trader's risk: unpaid gain counts toward maintenance margin
/// only, never toward the initial margin of a risk-increasing fill.
pub(crate) fn maintenance_credit(
    c: FundingCashState,
    gain: u128,
    increase: bool,
) -> Result<FundingCashState> {
    if increase || gain == 0 {
        return Ok(c);
    }
    Ok(FundingCashState {
        cash_numerator: c
            .cash_numerator
            .checked_add(as_i128(gain)?)
            .ok_or_else(overflow)?,
        remainder: c.remainder,
    })
}

/// Final uncovered-loss mirror from each trader's committed state
/// (`trader_loss` over cross cash and every compartment).
#[inline(never)]
pub(crate) fn reconcile(ph: &mut PhaseState, loss: [u128; 2]) -> Result<()> {
    let PhaseState {
        maker,
        taker,
        ledger,
        ..
    } = ph;
    maker.reconcile_loss(ledger, loss[0])?;
    taker.reconcile_loss(ledger, loss[1])
}

/// Phases 1 and 2 for both sides, maker first, under the settlement policy.
pub(crate) fn record(
    ph: &mut PhaseState,
    sides: [&mut SideCash; 2],
    totals: &mut FundingTotals,
) -> Result<()> {
    record_with(ph, sides, totals, NET_LOSS_AGAINST_OWN_GAIN)
}

/// `record` with the netting switch given, so both settings stay testable.
#[inline(never)]
pub(crate) fn record_with(
    ph: &mut PhaseState,
    sides: [&mut SideCash; 2],
    totals: &mut FundingTotals,
    net_own_gain: bool,
) -> Result<()> {
    let PhaseState {
        maker,
        taker,
        ledger,
        report,
        other_loss,
        first_ticket,
        fresh,
        rated,
        ..
    } = ph;
    for (i, (side, account)) in sides.into_iter().zip([maker, taker]).enumerate() {
        let pnl = side
            .selected
            .cash_numerator
            .checked_sub(side.before.cash_numerator)
            .ok_or_else(overflow)?;
        report.pnl[i] = pnl;
        if pnl > 0 {
            add(side.selected, totals, -pnl)?;
            let mut gain = pnl.unsigned_abs();
            if side.cross.is_some() {
                // An isolated compartment's own debt (exact, carry included,
                // rounded up to whole units) is netted first: the compartment
                // may not close or release below zero.
                let k = gain.min(debt(side.selected)?);
                add(side.selected, totals, as_i128(k)?)?;
                gain -= k;
            }
            // Only under the netting policy: the trader's own cross debt
            // next, exact (carry included) and rounded up, so no fraction of
            // a unit is left owed. Off, a gain not yet backed by free shares
            // never pays an earlier loss: it is queued (and paid in FIFO
            // order in Phase 3 like any gain), and the loss waits for shares
            // or the borrow.
            if net_own_gain {
                let cross = side.cross();
                rated.convert(i, cross, &mut totals.cash_numerator)?;
                let k = gain.min(rated.debt(i, cross.remainder)?);
                add(cross, totals, as_i128(k)?)?;
                gain -= k;
            }
            account.enqueue(ledger, gain, *first_ticket)?;
            fresh[i] = gain;
        }
        // The side's loss is taken from its shares here, at the fill's rate
        // (`ceil(L / R)`); what they cannot cover is the USD pending loss.
        let cross = side.cross();
        rated.convert(i, cross, &mut totals.cash_numerator)?;
        let owed = rated.debt(i, cross.remainder)?;
        if net_own_gain && owed != 0 {
            let k = account.offset(ledger, owed)?;
            add(cross, totals, as_i128(k)?)?;
            rated.convert(i, cross, &mut totals.cash_numerator)?;
        }
        // The rest waits for the separate `cover_pending_loss` instruction
        // (debt-pool borrow when margin allows).
        // The whole uncovered loss, so Phase 3 sees every positive claim: a
        // negative compartment hides a claim in the aggregate as cross does.
        let carry = side.cross().remainder;
        let mut loss = rated
            .debt(i, carry)?
            .checked_add(other_loss[i])
            .ok_or_else(overflow)?;
        if side.cross.is_some() {
            loss = loss
                .checked_add(debt(side.selected)?)
                .ok_or_else(overflow)?;
        }
        account.reconcile_loss(ledger, loss)?;
    }
    Ok(())
}

/// Phase 3: pays whichever of the two traders holds the head of the queue, as
/// far as free shares allow, until neither does. An entry's fee part is paid
/// first, into the fee reserve in whole share atoms. Of the trader's part,
/// the gain this side realised in this fill is paid into the bucket the fill
/// settled, where a gain paid in full has always landed (an isolated leg's
/// compartment, in USD, released to cross when the position closes). Any
/// other gain, including an older overflow that took a ticket in this fill,
/// is paid into cross shares: it was realised elsewhere, and a compartment
/// stands alone. The free shares are measured on the in-flight split: both
/// sides converted at the fill's rate. Nothing is paid while
/// `hold_gains` is set (a path running at an Alarm reading).
#[inline(never)]
pub(crate) fn pay(
    ph: &mut PhaseState,
    sides: [&mut SideCash; 2],
    totals: &mut FundingTotals,
) -> Result<()> {
    if ph.hold_gains {
        return Ok(());
    }
    let PhaseState {
        maker,
        taker,
        ledger,
        report,
        deposited,
        fees,
        rated,
        first_ticket,
        fresh,
        ..
    } = ph;
    let accounts = [maker, taker];
    let [ms, ts] = sides;
    loop {
        let mut popped = false;
        for i in 0..2 {
            if accounts[i].head(ledger).is_none() {
                continue;
            }
            let ticket = ledger.head_ticket;
            let pool = rated.pool_totals([ms.cross(), ts.cross()], totals)?;
            let free = share_ledger::free_shares(
                *deposited,
                *fees,
                pool,
                ledger.pending_loss_total,
                ledger.open_residual,
                rated.rate,
            )?;
            // Only this fill's own gain (`fresh`) goes to the settled
            // bucket; an older gain, including an overflow requeued with a
            // ticket in this fill, goes to cross shares.
            let own = if ticket >= *first_ticket { fresh[i] } else { 0 };
            let side = if i == 0 { &mut *ms } else { &mut *ts };
            let into = if side.cross.is_some() {
                PayInto::Compartment { own }
            } else {
                PayInto::Shares
            };
            let paid = accounts[i].pay_head(ledger, free, rated.rate, into)?;
            *fees = fees.checked_add(paid.fee.atoms).ok_or_else(overflow)?;
            report.queued_fee_atoms[i] = report.queued_fee_atoms[i]
                .checked_add(paid.fee.atoms)
                .ok_or_else(overflow)?;
            let trader = paid.trader()?;
            // Into a compartment the fee part's rounding comes out of this
            // fill's own gain first (`FundingSettlement::pay_head`).
            let own_cleared = match into {
                PayInto::Compartment { .. } => paid
                    .own
                    .usd
                    .checked_add(paid.rounding.min(own))
                    .ok_or_else(overflow)?,
                PayInto::Shares => trader.min(own),
            };
            fresh[i] = fresh[i].checked_sub(own_cleared).ok_or_else(overflow)?;
            add(side.selected, totals, as_i128(paid.own.credit)?)?;
            rated.credit(
                i,
                paid.cross.credit,
                side.cross(),
                &mut totals.cash_numerator,
            )?;
            rated.paid_shares[i] = rated.paid_shares[i]
                .checked_add(paid.cross.credit)
                .ok_or_else(overflow)?;
            report.paid[i] = report.paid[i].checked_add(trader).ok_or_else(overflow)?;
            popped |= paid.popped;
        }
        if !popped {
            return Ok(());
        }
    }
}

/// Side `i`'s settled cash as a fee payer: its cross shares, or its isolated
/// compartment's USD.
fn settled_cash(compartment: bool, i: usize, c: &mut FundingCashState) -> FeeCash<'_> {
    if compartment {
        FeeCash::Usd(c)
    } else {
        FeeCash::Cross(i, c)
    }
}

/// The fill's fee on the bound routes, after Phase 3, paid in whole share
/// atoms at the fill's rate (`clearing_funding_fees::stage_in_shares`).
///
/// A side whose fill increases its risk (opening, adding or flipping) must pay
/// its whole fee from its cash: unpaid pending gain never funds new risk, so
/// such a fill is refused when its cash is short (`ClearingError::Health`).
///
/// A side that does not increase its risk and cannot pay its whole fee from
/// its cash leaves the unpaid USD part, whole atoms, in one queued entry of
/// that trader (`FundingSettlement::fee_place`): the newest whose trader part
/// can hold it, which is the entry holding this fill's pending gain when that
/// fits, otherwise an older one, whichever fill created it. An isolated leg's
/// fee may so wait in gain from the trader's other positions. That entry's
/// trader part shrinks and its fee part grows by the same amount, so the
/// queue total and order are unchanged and the fee is booked only when its
/// gain is paid (in whole share atoms at that payment's rate). What the cash
/// can pay now is the USD whose whole atoms its spendable whole share atoms
/// cover (`share_ledger::payable_usd`). When no single entry can hold the
/// rest the fill is refused (`ClearingError::Health`). With a maker rebate,
/// only the taker fee net of the rebate can wait: the rebate is credited in
/// this fill and must be backed by fee the taker paid now.
///
/// `prices[0]` prices the maker slot's fee and `prices[1]` the taker slot's;
/// under `FeeRole::Taker` the maker slot pays the taker fee and has no rebate.
/// `maker` and `taker` are the settled cash of each side (its cross shares,
/// or its isolated compartment's USD when `rated.compartment` says so).
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn stage_fees(
    ph: &mut PhaseState,
    schedule: &crate::instructions::settlement::clearing_funding_fees::FeeSchedule,
    size: u64,
    prices: [u64; 2],
    maker_fee_role: FeeRole,
    maker: &mut FundingCashState,
    taker: &mut FundingCashState,
    maker_opening: Option<&mut FundingCashState>,
    taker_opening: Option<&mut FundingCashState>,
    aggregate: &mut i128,
    backing: u64,
    increase: [bool; 2],
) -> Result<u64> {
    use crate::instructions::settlement::clearing_funding_fees as fees;
    let charged = fees::charges_priced(schedule, size, prices[0], prices[1], maker_fee_role)?;
    ph.report.fees = charged;
    let fees::SlotFees {
        taker_slot: tf,
        maker_slot: mf,
        maker_rebate: rebate,
    } = charged;
    let due = [if rebate { 0 } else { mf }, tf];
    // A rebate above the taker fee is refused by `stage_in_shares`; nothing
    // waits then.
    let room = [due[0], if rebate { tf.saturating_sub(mf) } else { tf }];
    let opening = [maker_opening.is_some(), taker_opening.is_some()];
    let compartment = ph.rated.compartment;
    let rate = ph.rated.rate;
    let mut maker = settled_cash(compartment[0], 0, maker);
    let mut taker = settled_cash(compartment[1], 1, taker);
    let scale = BASE_SCALE as u128;
    let mut defer = [0u64; 2];
    let mut place = [None; 2];
    for i in 0..2 {
        if increase[i] || opening[i] {
            continue;
        }
        let payer = if i == 0 { &mut maker } else { &mut taker };
        let atoms = payer.spendable_atoms(&mut ph.rated, aggregate)?;
        let afford =
            u64::try_from(share_ledger::payable_usd(atoms, rate)? / scale).unwrap_or(u64::MAX);
        if afford >= due[i] {
            continue;
        }
        let short = due[i] - afford;
        if short > room[i] {
            continue;
        }
        let account = if i == 0 { &ph.maker } else { &ph.taker };
        if let Some(p) = u128::from(short)
            .checked_mul(scale)
            .and_then(|v| account.fee_place(v))
        {
            defer[i] = short;
            place[i] = Some(p);
        }
    }
    let staged = fees::stage_in_shares(
        schedule,
        size,
        prices,
        maker_fee_role,
        maker,
        taker,
        maker_opening.map(|c| FeeCash::Cross(0, c)),
        taker_opening.map(|c| FeeCash::Cross(1, c)),
        &mut ph.rated,
        aggregate,
        ph.fees,
        backing,
        defer,
    )?;
    ph.report.fee_atoms = staged.atoms;
    for (i, account) in [&mut ph.maker, &mut ph.taker].into_iter().enumerate() {
        if let Some(p) = place[i] {
            let fee = u128::from(defer[i]) * scale;
            // Phase 3 has already run, so this update only keeps `fresh` true
            // to its meaning; nothing after it reads `fresh`.
            // This fill's own pending gain sits only in the newest entry; a fee
            // placed there is taken from it first, and only that part leaves
            // `fresh`. A fee placed in an older entry leaves `fresh` alone.
            let own = account.newest_place() == Some(p);
            account.defer_fee(p, fee)?;
            if own {
                ph.fresh[i] -= fee.min(ph.fresh[i]);
            }
        }
    }
    ph.report.gain = [ph.maker.pending_gain()?, ph.taker.pending_gain()?];
    Ok(staged.reserve)
}

#[cfg(test)]
mod tests;
