//! Pending settlement state of a domain-2 pool.
//!
//! A realised loss stays in the trader's cross cash: the negative part of that
//! cash is the uncovered pending loss, so every health reader, liquidation
//! included, already sees it. A realised gain is not cash until the pool has
//! free USDaf to back it; until then it waits here as a pending gain.
//!
//! Pending gains are paid first in, first out. Every new pending gain gets the
//! next ticket from the pool ledger. A trader's gains sit in their own account
//! in ticket order, and a ticket leaves the queue only at the head: the ledger's
//! `head_ticket` cursor moves past a ticket only when the account holding it
//! shows the ticket fully paid. A gain netted against the trader's own loss
//! (only under the settlement netting policy) keeps its ticket (possibly at
//! zero), so the cursor never has to skip an entry it cannot prove settled. A gain arriving while all of a trader's
//! slots are taken waits, ticketless, in that trader's overflow and is queued
//! at the back when one of their slots frees, so a full account never refuses
//! a fill and never jumps anyone.
//!
//! An entry may also carry a fee part: the fee of a fill that did not increase
//! the trader's risk and that cash could not pay, left in one of this trader's
//! queued entries. It is paid first, into the fee reserve, when USDaf is paid
//! for the entry, so fees are booked only against real USDaf.
//!
//! All amounts are in the cash unit, USD / 10^12 (`FundingCash.cash`).
use anchor_lang::prelude::*;

use crate::{clearing::BASE_SCALE, errors::SettlementError};

pub use crate::constants::FUNDING_SETTLEMENT_LEDGER_SEED;
pub use crate::constants::FUNDING_SETTLEMENT_SEED;
pub const FUNDING_SETTLEMENT_VERSION: u8 = 1;
/// Pending-gain entries one trader can hold at once. A further gain never
/// merges into an older entry, which would let it jump the queue: it waits in
/// the account's overflow, behind every entry of this trader, until a slot frees.
pub const MAX_PENDING_GAIN_SLOTS: usize = 8;

/// One queued pending gain. `amount + fee` is what the queue owes for the
/// ticket. `fee` is the fee of a fill that did not increase the trader's risk
/// and that cash could not pay, left in one of this trader's queued entries: it
/// belongs to the fee reserve and is paid there first, and only when real USDaf
/// is paid out for this entry. It is always whole USDaf atoms (a multiple of
/// `BASE_SCALE` cash units).
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct PendingGainSlot {
    pub ticket: u64,
    /// The trader's part.
    pub amount: u128,
    /// The fee reserve's part.
    pub fee: u128,
}

/// A queued entry of one trader that can hold a deferred fee.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FeePlace {
    /// The ticketless overflow.
    Overflow,
    /// The slot at this index (oldest ticket first).
    Slot(usize),
}

#[account]
#[derive(Debug, PartialEq, Eq)]
pub struct FundingSettlement {
    pub version: u8,
    pub units: u8,
    pub epoch: u64,
    pub pool: Pubkey,
    pub trader_account: Pubkey,
    /// The trader's uncovered loss as last added to the ledger total: the
    /// negative part of cross cash plus that of every isolated compartment
    /// (`trader_loss`). Each settlement-aware path replaces it with the current
    /// value, and `reconcile_funding_settlement` does so on demand, so a change
    /// made by a path that ignores the ledger is corrected the next time the
    /// trader is settled or reconciled.
    pub recorded_loss: u128,
    pub slot_count: u8,
    /// Pending gains, oldest ticket first; entries past `slot_count` are zero.
    pub slots: [PendingGainSlot; MAX_PENDING_GAIN_SLOTS],
    /// Pending gain that arrived while every slot was taken: the trader's part
    /// and the fee reserve's part. It has no ticket, so it is never paid; when a
    /// slot frees it is queued at the back with a fresh ticket. Non-zero only
    /// while every slot is taken.
    pub overflow: u128,
    pub overflow_fee: u128,
    pub bump: u8,
}

#[account]
#[derive(Debug, PartialEq, Eq)]
pub struct FundingSettlementLedger {
    pub version: u8,
    pub units: u8,
    pub epoch: u64,
    pub pool: Pubkey,
    /// Sum of every trader's pending gain: each entry's and overflow's trader
    /// part plus fee part.
    pub pending_gain_total: u128,
    /// Sum of every trader's `recorded_loss`.
    pub pending_loss_total: u128,
    /// Ticket the next pending gain receives. Tickets start at 1.
    pub next_ticket: u64,
    /// Oldest ticket still in the queue; equal to `next_ticket` when empty.
    pub head_ticket: u64,
    pub bump: u8,
    /// Copy-slice price residual not booked to the fee reserve yet, cash
    /// numerator units: what excess-side followers paid beyond their
    /// counterparties' prices, in open slices and in closed slices whose
    /// residual custody did not cover at their close. A gap of a leg that
    /// opened positions sits in their basis, not in cash, until the positions
    /// realize it. No trader is ever paid from it (`share_ledger::free_shares`).
    pub open_residual: u128,
    /// Of `open_residual`, the part of closed slices still unbooked: a close
    /// books only what custody covers, and the next close on this pool books
    /// this part first.
    pub closed_residual: u128,
    /// The sUSDaf shares `closed_residual` collected (share units): a close
    /// books at most these, and they carry the cap of a residual a close
    /// left unbooked to the close that books it.
    pub closed_residual_shares: u128,
}

impl FundingSettlement {
    pub const LEN: usize =
        8 + 1 + 1 + 8 + 32 + 32 + 16 + 1 + MAX_PENDING_GAIN_SLOTS * (8 + 16 + 16) + 16 + 16 + 1;
}

impl FundingSettlementLedger {
    pub const LEN: usize = 8 + 1 + 1 + 8 + 32 + 16 + 16 + 8 + 8 + 1 + 16 + 16 + 16;
    pub const FIRST_TICKET: u64 = 1;
}

fn overflow() -> Error {
    error!(crate::errors::VegaError::MathOverflow)
}

/// Where the trader part of a head payment goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PayInto {
    /// All of it into the trader's cross shares.
    Shares,
    /// Up to `own` (cash units, the gain the current fill realised) into an
    /// isolated compartment, which holds USD; the rest into cross shares.
    Compartment { own: u128 },
}

/// What one payment of the queue head cleared and what it paid.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct HeadPaid {
    /// The fee part cleared (cash units, whole USD atoms) and the whole
    /// share atoms the fee reserve receives for it.
    pub fee: crate::math::share_ledger::FeePaid,
    /// Into the compartment (`PayInto::Compartment`): cash units.
    pub own: crate::math::share_ledger::GainPaid,
    /// Into cross shares: share units.
    pub cross: crate::math::share_ledger::GainPaid,
    /// The ticket left the queue.
    pub popped: bool,
    /// Cash units of the trader part cleared for the fee part's whole-atom
    /// rounding: the value of the reserve's atoms rounded up, less the fee
    /// part, at most the trader part (0 at par). The fee comes out of the
    /// trader's gain, so the trader, not the pool, bears it.
    pub rounding: u128,
}

impl HeadPaid {
    /// The trader part cleared from the queue (cash units): the fee part's
    /// rounding and what was paid into the compartment and cross shares.
    pub fn trader(&self) -> Result<u128> {
        self.rounding
            .checked_add(self.own.usd)
            .and_then(|v| v.checked_add(self.cross.usd))
            .ok_or_else(overflow)
    }
}

impl FundingSettlement {
    fn live(&self) -> Result<&[PendingGainSlot]> {
        self.slots
            .get(..usize::from(self.slot_count))
            .ok_or_else(|| error!(SettlementError::SettlementBinding))
    }

    fn has_overflow(&self) -> bool {
        self.overflow != 0 || self.overflow_fee != 0
    }

    /// The trader's own pending gain: every entry's and the overflow's trader
    /// part. This is what counts toward maintenance margin; fee parts are owed
    /// to the fee reserve, not to the trader.
    pub fn pending_gain(&self) -> Result<u128> {
        self.live()?.iter().try_fold(self.overflow, |sum, s| {
            sum.checked_add(s.amount).ok_or_else(overflow)
        })
    }

    /// Everything the queue owes for this account (trader and fee parts),
    /// the account's share of `pending_gain_total`.
    pub fn pending_total(&self) -> Result<u128> {
        self.live()?.iter().try_fold(
            self.overflow
                .checked_add(self.overflow_fee)
                .ok_or_else(overflow)?,
            |sum, s| {
                sum.checked_add(s.amount)
                    .and_then(|v| v.checked_add(s.fee))
                    .ok_or_else(overflow)
            },
        )
    }

    /// Records a new pending gain behind every entry of this trader. When the
    /// account has an overflow, the gain joins it (the overflow is already
    /// this trader's newest, ticketless part). When this trader's newest entry
    /// holds the queue's last ticket and that ticket was issued in the current
    /// fill (`ticket >= merge_from`), the gain joins it: no other ticket lies
    /// behind it, so nobody is jumped, and an older entry's place is not reused
    /// for a newer gain. Otherwise it takes a new ticket, or, with every slot
    /// taken, starts the overflow. A full account never refuses a gain.
    pub fn enqueue(
        &mut self,
        ledger: &mut FundingSettlementLedger,
        amount: u128,
        merge_from: u64,
    ) -> Result<()> {
        if amount == 0 {
            return Ok(());
        }
        let pending_gain_total = ledger
            .pending_gain_total
            .checked_add(amount)
            .ok_or_else(overflow)?;
        let n = usize::from(self.slot_count);
        let tail = n.checked_sub(1).map(|i| self.slots[i].ticket);
        let merge =
            tail.is_some_and(|t| t >= merge_from && t.checked_add(1) == Some(ledger.next_ticket));
        if self.has_overflow() || (n >= MAX_PENDING_GAIN_SLOTS && !merge) {
            self.overflow = self.overflow.checked_add(amount).ok_or_else(overflow)?;
        } else if merge {
            self.slots[n - 1].amount = self.slots[n - 1]
                .amount
                .checked_add(amount)
                .ok_or_else(overflow)?;
        } else {
            let ticket = ledger.next_ticket;
            ledger.next_ticket = ticket.checked_add(1).ok_or_else(overflow)?;
            self.slots[n] = PendingGainSlot {
                ticket,
                amount,
                fee: 0,
            };
            self.slot_count += 1;
        }
        ledger.pending_gain_total = pending_gain_total;
        Ok(())
    }

    /// Nets up to `amount` of the trader's own pending gain against a loss the
    /// trader owes the pool, newest first (the overflow, then the entries from
    /// the back) so the oldest keep their place. Only trader parts are netted:
    /// a fee part is owed to the fee reserve and needs real USDaf. Returns the
    /// amount netted. Entries stay in the queue even at zero.
    pub fn offset(&mut self, ledger: &mut FundingSettlementLedger, amount: u128) -> Result<u128> {
        let mut left = amount;
        let k = self.overflow.min(left);
        self.overflow -= k;
        left -= k;
        for slot in self.slots[..usize::from(self.slot_count)].iter_mut().rev() {
            if left == 0 {
                break;
            }
            let k = slot.amount.min(left);
            slot.amount -= k;
            left -= k;
        }
        let netted = amount - left;
        ledger.pending_gain_total = ledger
            .pending_gain_total
            .checked_sub(netted)
            .ok_or_else(overflow)?;
        Ok(netted)
    }

    /// The trader and fee parts of the queue's head ticket, when this account
    /// holds it.
    pub fn head(&self, ledger: &FundingSettlementLedger) -> Option<(u128, u128)> {
        (self.slot_count > 0 && self.slots[0].ticket == ledger.head_ticket)
            .then_some((self.slots[0].amount, self.slots[0].fee))
    }

    /// Pays the head ticket from `free` free share units at `rate` (the
    /// payout conversions of `share_ledger`): its fee part first, into the
    /// fee reserve in whole share atoms (the part whose whole atoms are
    /// free, the rest stays pending), and only once the fee part is paid in
    /// full, the trader's part: first the fee's whole-atom rounding
    /// (`HeadPaid::rounding`) is cleared from it, then the rest is paid
    /// (`floor(G / R)` shares when they are free, else the free shares and
    /// the queue less their value). Into a compartment the rounding comes
    /// out of the fill's own gain first. A fully
    /// paid ticket leaves the queue and the cursor moves to the next ticket;
    /// an overflow then joins the back of the queue with a fresh ticket.
    pub fn pay_head(
        &mut self,
        ledger: &mut FundingSettlementLedger,
        free: u128,
        rate: u64,
        into: PayInto,
    ) -> Result<HeadPaid> {
        use crate::math::share_ledger as sl;
        let (amount, fee) = self
            .head(ledger)
            .ok_or_else(|| error!(SettlementError::NotQueueHead))?;
        let mut paid = HeadPaid {
            fee: sl::fee_payable(fee, free, rate)?,
            ..HeadPaid::default()
        };
        if paid.fee.usd == fee {
            let mut left = free
                .checked_sub(
                    u128::from(paid.fee.atoms)
                        .checked_mul(sl::ATOM)
                        .ok_or_else(overflow)?,
                )
                .ok_or_else(overflow)?;
            // The reserve's whole atoms are worth more than the fee part; the
            // fee comes out of the trader's gain, so the difference does too.
            paid.rounding = sl::atoms_value_ceil(paid.fee.atoms, rate)?
                .checked_sub(fee)
                .ok_or_else(overflow)?
                .min(amount);
            let mut rest = amount.checked_sub(paid.rounding).ok_or_else(overflow)?;
            if let PayInto::Compartment { own } = into {
                let own = amount.min(own);
                let from_own = paid.rounding.min(own);
                let own_pay = own.checked_sub(from_own).ok_or_else(overflow)?;
                // Of the trader part left after the rounding, the cross part.
                let cross = rest.checked_sub(own_pay).ok_or_else(overflow)?;
                paid.own = sl::gain_usd(own_pay, left, rate)?;
                left = left.checked_sub(paid.own.cost).ok_or_else(overflow)?;
                rest = if paid.own.usd == own_pay { cross } else { 0 };
            }
            paid.cross = sl::gain_shares(rest, left, rate)?;
        }
        paid.popped = self.reduce_head(ledger, paid.fee.usd, paid.trader()?)?;
        Ok(paid)
    }

    /// Clears exactly `fee` of the head's fee part and `trader` of its trader
    /// part (cash units; the trader part only once the fee part is clear),
    /// from the head and from `pending_gain_total`. Returns whether the
    /// ticket left the queue.
    fn reduce_head(
        &mut self,
        ledger: &mut FundingSettlementLedger,
        fee: u128,
        trader: u128,
    ) -> Result<bool> {
        let (amount, part) = self
            .head(ledger)
            .ok_or_else(|| error!(SettlementError::NotQueueHead))?;
        // The callers compute both from the head itself; anything else is an
        // arithmetic fault.
        require!(
            fee <= part && trader <= amount && (trader == 0 || fee == part),
            crate::errors::VegaError::MathOverflow
        );
        let paid = fee.checked_add(trader).ok_or_else(overflow)?;
        ledger.pending_gain_total = ledger
            .pending_gain_total
            .checked_sub(paid)
            .ok_or_else(overflow)?;
        self.slots[0].fee = part - fee;
        self.slots[0].amount = amount - trader;
        let popped = self.slots[0].fee == 0 && self.slots[0].amount == 0;
        if popped {
            self.pop(ledger)?;
        }
        Ok(popped)
    }

    /// Nets up to `amount` of the head ticket's trader part against a loss the
    /// trader owes the pool (no free USDaf needed). The ticket leaves the queue
    /// when nothing is left of it. Returns the amount netted.
    pub fn net_head(&mut self, ledger: &mut FundingSettlementLedger, amount: u128) -> Result<u128> {
        let (trader, fee) = self
            .head(ledger)
            .ok_or_else(|| error!(SettlementError::NotQueueHead))?;
        let k = trader.min(amount);
        ledger.pending_gain_total = ledger
            .pending_gain_total
            .checked_sub(k)
            .ok_or_else(overflow)?;
        self.slots[0].amount = trader - k;
        if self.slots[0].amount == 0 && fee == 0 {
            self.pop(ledger)?;
        }
        Ok(k)
    }

    /// Removes the fully paid head entry and moves the cursor on. A slot is
    /// now free, so an overflow joins the back of the queue with a fresh ticket.
    fn pop(&mut self, ledger: &mut FundingSettlementLedger) -> Result<()> {
        let n = usize::from(self.slot_count);
        self.slots.copy_within(1..n, 0);
        self.slots[n - 1] = PendingGainSlot::default();
        self.slot_count -= 1;
        ledger.head_ticket = ledger.head_ticket.checked_add(1).ok_or_else(overflow)?;
        if self.has_overflow() {
            let ticket = ledger.next_ticket;
            ledger.next_ticket = ticket.checked_add(1).ok_or_else(overflow)?;
            self.slots[n - 1] = PendingGainSlot {
                ticket,
                amount: self.overflow,
                fee: self.overflow_fee,
            };
            self.slot_count += 1;
            self.overflow = 0;
            self.overflow_fee = 0;
        }
        Ok(())
    }

    /// The trader's newest queued entry: the overflow when there is one, else
    /// the last occupied slot. A gain still pending from the current fill
    /// always sits there.
    pub fn newest_place(&self) -> Option<FeePlace> {
        if self.has_overflow() {
            return Some(FeePlace::Overflow);
        }
        usize::from(self.slot_count)
            .checked_sub(1)
            .map(FeePlace::Slot)
    }

    /// Where a deferred fee of `fee` (cash units) waits: the newest of the
    /// trader's queued entries whose trader part can hold all of it, whichever
    /// fill created it. The overflow is checked first, then the slots from
    /// the newest, so the entry holding the current fill's pending gain is
    /// preferred when it fits. `None` when no single entry can hold it: a fee
    /// is never split across entries.
    pub fn fee_place(&self, fee: u128) -> Option<FeePlace> {
        if self.has_overflow() && self.overflow >= fee {
            return Some(FeePlace::Overflow);
        }
        (0..usize::from(self.slot_count).min(MAX_PENDING_GAIN_SLOTS))
            .rev()
            .find(|&i| self.slots[i].amount >= fee)
            .map(FeePlace::Slot)
    }

    /// Moves `fee` (cash units, whole atoms) of the entry at `place` from the
    /// trader's part to the fee part. The entry's ticket, its place in the
    /// queue and its total, and so the ledger total, are unchanged.
    pub fn defer_fee(&mut self, place: FeePlace, fee: u128) -> Result<()> {
        // The caller takes `place` from `fee_place`; anything else is an
        // arithmetic fault, not a binding problem.
        let fault = || error!(crate::errors::VegaError::MathOverflow);
        if fee % BASE_SCALE as u128 != 0 {
            return Err(fault());
        }
        let has_overflow = self.has_overflow();
        let live = usize::from(self.slot_count);
        let (amount, part) = match place {
            FeePlace::Overflow if has_overflow => (&mut self.overflow, &mut self.overflow_fee),
            FeePlace::Slot(i) if i < live => {
                let s = self.slots.get_mut(i).ok_or_else(fault)?;
                (&mut s.amount, &mut s.fee)
            }
            _ => return Err(fault()),
        };
        if fee > *amount {
            return Err(fault());
        }
        let grown = part.checked_add(fee).ok_or_else(overflow)?;
        *amount -= fee;
        *part = grown;
        Ok(())
    }

    /// Replaces the recorded uncovered loss with `actual` (`trader_loss`).
    pub fn reconcile_loss(
        &mut self,
        ledger: &mut FundingSettlementLedger,
        actual: u128,
    ) -> Result<()> {
        ledger.pending_loss_total = ledger
            .pending_loss_total
            .checked_sub(self.recorded_loss)
            .and_then(|v| v.checked_add(actual))
            .ok_or_else(overflow)?;
        self.recorded_loss = actual;
        Ok(())
    }
}

impl FundingSettlement {
    /// The account is this pool's settlement account for `trader`, at its
    /// canonical address, in the pool's epoch.
    pub fn require_bound(
        &self,
        key: Pubkey,
        pool: Pubkey,
        epoch: u64,
        trader: Pubkey,
    ) -> Result<()> {
        let canonical = Pubkey::create_program_address(
            &[
                FUNDING_SETTLEMENT_SEED,
                pool.as_ref(),
                trader.as_ref(),
                &[self.bump],
            ],
            &crate::ID,
        );
        require!(
            self.version == FUNDING_SETTLEMENT_VERSION
                && self.units == 1
                && self.epoch == epoch
                && self.pool == pool
                && self.trader_account == trader
                && usize::from(self.slot_count) <= MAX_PENDING_GAIN_SLOTS
                && (!self.has_overflow() || usize::from(self.slot_count) == MAX_PENDING_GAIN_SLOTS)
                && self.overflow_fee % BASE_SCALE as u128 == 0
                && self.slots.iter().all(|s| s.fee % BASE_SCALE as u128 == 0)
                && canonical.ok() == Some(key),
            SettlementError::SettlementBinding
        );
        Ok(())
    }
}

impl FundingSettlementLedger {
    /// The account is this pool's settlement ledger, at its canonical address,
    /// in the pool's epoch.
    pub fn require_bound(&self, key: Pubkey, pool: Pubkey, epoch: u64) -> Result<()> {
        let canonical = Pubkey::create_program_address(
            &[FUNDING_SETTLEMENT_LEDGER_SEED, pool.as_ref(), &[self.bump]],
            &crate::ID,
        );
        require!(
            self.version == FUNDING_SETTLEMENT_VERSION
                && self.units == 1
                && self.epoch == epoch
                && self.pool == pool
                && canonical.ok() == Some(key),
            SettlementError::SettlementBinding
        );
        Ok(())
    }
}

/// Whole cash units a balance owes, carry included, rounded up (against the
/// trader, so the recorded loss never understates the claims it offsets).
pub fn exact_debt(cash_numerator: i128, carry: i128) -> Result<u128> {
    // Normalized carry (under one cash unit) cannot change the sign of a
    // non-zero cash balance, so the debt follows without scaling (and without
    // overflow at the extremes of `i128`).
    if carry.unsigned_abs() < BASE_SCALE as u128 {
        return Ok(match cash_numerator.cmp(&0) {
            std::cmp::Ordering::Greater => 0,
            std::cmp::Ordering::Equal => u128::from(carry < 0),
            std::cmp::Ordering::Less => cash_numerator.unsigned_abs() + u128::from(carry < 0),
        });
    }
    let exact = cash_numerator
        .checked_mul(BASE_SCALE)
        .and_then(|v| v.checked_add(carry))
        .ok_or_else(overflow)?;
    if exact >= 0 {
        return Ok(0);
    }
    let owed = exact.unsigned_abs();
    let scale = BASE_SCALE as u128;
    Ok(owed / scale + u128::from(owed % scale != 0))
}

/// A trader's whole uncovered loss: the debt of cross cash plus that of every
/// isolated compartment. Compartment cash is part of the pool's aggregate cash,
/// so a negative compartment hides a positive claim elsewhere exactly as
/// negative cross cash does. `carry` is the compartment carry companion; when
/// it is absent each compartment is assumed to owe the most carry it can
/// (one unit less than a whole cash unit), so the loss is never understated.
/// `skip` leaves out the compartment of one market, which the caller counts
/// from its in-flight value.
pub fn trader_loss(
    cross_cash: i128,
    cross_carry: i128,
    portfolio: &crate::state::funding::FundingPortfolio,
    carry: Option<&[i128; 8]>,
    skip: Option<Pubkey>,
) -> Result<u128> {
    let p = &portfolio.state;
    let count = usize::from(p.position_count);
    require!(
        count <= p.positions.len(),
        SettlementError::SettlementBinding
    );
    let mut loss = exact_debt(cross_cash, cross_carry)?;
    for i in 0..count {
        if p.position_margin_modes[i] != 1 || Some(p.positions[i].market) == skip {
            continue;
        }
        let c = carry.map_or(-(BASE_SCALE - 1), |c| c[i]);
        loss = loss
            .checked_add(exact_debt(p.isolated_cash_numerators[i], c)?)
            .ok_or_else(overflow)?;
    }
    Ok(loss)
}

/// Free sUSDaf the pool can still credit to the head of the pending-gain
/// queue, valued in cash units (USD), rounded down (against the winner).
///
/// Backing is the custody mirror less the fee reserve, in share atoms; from
/// it come every claim (`share_ledger::claims`: the trader shares, positive
/// USD balances and positive carry) and the open copy-slice residual
/// (`ledger.open_residual`), which no trader may be paid from. A fee reserve
/// above the mirror leaves nothing free. Other pending gains are not
/// deducted: they are unpaid entitlements queued behind the head, and first
/// in, first out means the head is paid first. A new winner cannot use this
/// to jump the queue, because only the head is ever paid. `rate` is the
/// instruction's settlement rate (`share_ledger::PAR` where the path does not
/// take the rate accounts).
///
/// No instruction uses it: Phase 3 and the claim pay from
/// `share_ledger::free_shares` in share units. It stays public, hidden from
/// the documentation, as the integration suites' custody oracle.
#[doc(hidden)]
#[cfg(any(test, feature = "integration-tests"))]
pub fn free_for_head(
    deposited: u64,
    fees: u64,
    totals: crate::math::share_ledger::PoolTotals,
    ledger: &FundingSettlementLedger,
    rate: u64,
) -> Result<u128> {
    use crate::math::share_ledger as sl;
    sl::shares_value(
        sl::free_shares(
            deposited,
            fees,
            totals,
            ledger.pending_loss_total,
            ledger.open_residual,
            rate,
        )?,
        rate,
    )
}

/// Withdrawal floor: after the withdrawal, the custody mirror less the fee
/// reserve must still cover every claim in shares, so no withdrawal can take
/// sUSDaf that backs another trader's claim. The copy-slice residual is not
/// counted here: a withdrawal is bounded by the withdrawer's own balance,
/// and a residual from legs that opened positions is in their basis, not in
/// cash, so counting it would refuse every withdrawal in the pool.
pub fn require_solvency_floor(
    deposited_after: u64,
    fees: u64,
    totals_after: crate::math::share_ledger::PoolTotals,
    pending_loss_total: u128,
    rate: u64,
) -> Result<()> {
    crate::math::share_ledger::require_floor(
        deposited_after,
        fees,
        totals_after,
        pending_loss_total,
        rate,
    )
}

/// Whole share atoms a closing slice may book to the fee reserve: the
/// ledger's closed-but-unbooked residual first, then the closing slice's
/// `slice_residual` (cash numerator units, already in `open_residual`), at
/// most what custody holds above every claim on it. Rounded down, so the
/// venue never books sUSDaf custody does not hold; what is not booked stays
/// unbooked (and held from gain payments) for a later close in this pool.
///
/// The claims taken from custody (`share_ledger::residual_bookable`):
/// - the fee reserve already booked: fees held there may be sent to the fee
///   wallet at any time;
/// - every claim on custody (`share_ledger::claims`): what traders can
///   withdraw, as the withdrawal floor counts it;
/// - every queued pending gain, trader and fee parts (`pending_gain_total`):
///   a loser's debit already left the claims, so the value owed to a queued
///   winner sits in this slack and must not become fee reserve. Its fee
///   parts are owed to the reserve only when paid, so counting them too is
///   conservative;
/// - the residual of the slices still open (`open_residual` less the
///   candidate): theirs to book when they close.
pub fn residual_bookable(
    deposited: u64,
    fees: u64,
    totals: crate::math::share_ledger::PoolTotals,
    ledger: &FundingSettlementLedger,
    slice_residual: u128,
    rate: u64,
) -> Result<u64> {
    crate::math::share_ledger::residual_bookable(
        deposited,
        fees,
        totals,
        ledger.pending_loss_total,
        ledger.pending_gain_total,
        ledger.open_residual,
        ledger.closed_residual,
        slice_residual,
        rate,
    )
}

#[cfg(test)]
mod tests;
