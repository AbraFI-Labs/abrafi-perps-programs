use super::*;
use anchor_lang::{AccountSerialize, Discriminator};

use crate::math::share_ledger::{PoolTotals, PAR};

// The free shares (`share_ledger::free_shares`) as these tests were
// written: every balance in one par sum, at par, where a share is a dollar. At par the split into shares and USD does not change
// the numbers (`par_split_gives_the_same_custody_numbers` checks it).
fn free_shares_at_par(
    deposited: u64,
    fees: u64,
    aggregate: i128,
    carry: i128,
    ledger: &FundingSettlementLedger,
) -> Result<u128> {
    let totals = PoolTotals {
        shares: 0,
        usd: aggregate,
        carry,
    };
    crate::math::share_ledger::free_shares(
        deposited,
        fees,
        totals,
        ledger.pending_loss_total,
        ledger.open_residual,
        PAR,
    )
}

/// What a head payment cleared, in cash units, as the budget rule reported
/// it before the payout moved to shares.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct HeadPayment {
    fee: u128,
    trader: u128,
    popped: bool,
}

/// The head paid from a USD budget at par: free share units equal the
/// budget, the trader part goes to cross shares. At par the share payout
/// is exactly the old budget rule, so these tests keep its numbers.
trait Budget {
    fn pay_budget(&mut self, l: &mut FundingSettlementLedger, budget: u128) -> Result<HeadPayment>;
}

impl Budget for FundingSettlement {
    fn pay_budget(&mut self, l: &mut FundingSettlementLedger, budget: u128) -> Result<HeadPayment> {
        let p = self.pay_head(l, budget, PAR, PayInto::Shares)?;
        assert_eq!(p.cross.credit, p.cross.usd, "at par a share is a dollar");
        assert_eq!(u128::from(p.fee.atoms) * BASE_SCALE as u128, p.fee.usd);
        Ok(HeadPayment {
            fee: p.fee.usd,
            trader: p.trader()?,
            popped: p.popped,
        })
    }
}

fn require_solvency_floor(
    deposited_after: u64,
    fees: u64,
    aggregate_after: i128,
    carry: i128,
    pending_loss_total: u128,
) -> Result<()> {
    super::require_solvency_floor(
        deposited_after,
        fees,
        PoolTotals {
            shares: 0,
            usd: aggregate_after,
            carry,
        },
        pending_loss_total,
        PAR,
    )
}

fn residual_bookable(
    deposited: u64,
    fees: u64,
    aggregate: i128,
    carry: i128,
    ledger: &FundingSettlementLedger,
    slice_residual: u128,
) -> Result<u64> {
    let totals = PoolTotals {
        shares: 0,
        usd: aggregate,
        carry,
    };
    super::residual_bookable(deposited, fees, totals, ledger, slice_residual, PAR)
}

/// The same pool written as split balances (shares for the positive part,
/// USD for the losses) gives the same free amount, floor and residual as
/// the single par sum.
#[test]
fn par_split_gives_the_same_custody_numbers() {
    const S: i128 = crate::clearing::BASE_SCALE;
    let mut l = ledger();
    l.pending_loss_total = (5 * S) as u128;
    l.pending_gain_total = (3 * S) as u128;
    l.open_residual = (4 * S) as u128;
    // Par sum 55 = shares 60 + USD -5.
    let split = PoolTotals {
        shares: 60 * S,
        usd: -5 * S,
        carry: 7,
    };
    let one = PoolTotals {
        shares: 0,
        usd: 55 * S,
        carry: 7,
    };
    for (d, f) in [(100u64, 10u64), (70, 10), (66, 10), (5, 10)] {
        assert_eq!(
            crate::math::share_ledger::free_shares(
                d,
                f,
                split,
                l.pending_loss_total,
                l.open_residual,
                PAR
            )
            .unwrap(),
            crate::math::share_ledger::free_shares(
                d,
                f,
                one,
                l.pending_loss_total,
                l.open_residual,
                PAR
            )
            .unwrap()
        );
        assert_eq!(
            super::require_solvency_floor(d, f, split, l.pending_loss_total, PAR).is_ok(),
            super::require_solvency_floor(d, f, one, l.pending_loss_total, PAR).is_ok()
        );
        assert_eq!(
            super::residual_bookable(d, f, split, &l, (2 * S) as u128, PAR).unwrap(),
            super::residual_bookable(d, f, one, &l, (2 * S) as u128, PAR).unwrap()
        );
    }
}

/// The whole amount of the queue's head ticket, when `s` holds it.
trait HeadAmount {
    fn head_amount(&self, ledger: &FundingSettlementLedger) -> Option<u128>;
}

impl HeadAmount for FundingSettlement {
    fn head_amount(&self, ledger: &FundingSettlementLedger) -> Option<u128> {
        self.head(ledger)
            .map(|(a, f)| a.checked_add(f).expect("head total"))
    }
}

const S: i128 = BASE_SCALE;
const OVERFLOW: u32 = 6000 + crate::errors::VegaError::MathOverflow as u32;

fn ledger() -> FundingSettlementLedger {
    FundingSettlementLedger {
        version: FUNDING_SETTLEMENT_VERSION,
        units: 1,
        epoch: 7,
        pool: Pubkey::new_unique(),
        pending_gain_total: 0,
        pending_loss_total: 0,
        next_ticket: FundingSettlementLedger::FIRST_TICKET,
        head_ticket: FundingSettlementLedger::FIRST_TICKET,
        bump: 255,
        open_residual: 0,
        closed_residual: 0,
        closed_residual_shares: 0,
    }
}

fn account() -> FundingSettlement {
    FundingSettlement {
        version: FUNDING_SETTLEMENT_VERSION,
        units: 1,
        epoch: 7,
        pool: Pubkey::new_unique(),
        trader_account: Pubkey::new_unique(),
        recorded_loss: 0,
        slot_count: 0,
        slots: [PendingGainSlot::default(); MAX_PENDING_GAIN_SLOTS],
        overflow: 0,
        overflow_fee: 0,
        bump: 255,
    }
}

fn code<T: std::fmt::Debug>(r: Result<T>) -> u32 {
    match r.expect_err("must refuse") {
        Error::AnchorError(e) => e.error_code_number,
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn serialized_lengths_match_the_declared_sizes() {
    let mut a = Vec::new();
    account().try_serialize(&mut a).unwrap();
    assert_eq!(a.len(), FundingSettlement::LEN);
    assert_eq!(FundingSettlement::LEN, 452);
    assert_eq!(&a[..8], FundingSettlement::DISCRIMINATOR);
    let mut l = Vec::new();
    ledger().try_serialize(&mut l).unwrap();
    assert_eq!(l.len(), FundingSettlementLedger::LEN);
    assert_eq!(FundingSettlementLedger::LEN, 147);
    // `open_residual`, `closed_residual` and `closed_residual_shares` are
    // appended after `bump`, so every older field keeps its offset.
    let mut r = ledger();
    r.bump = 0xa5;
    r.open_residual = 0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10;
    r.closed_residual = 0x1112_1314_1516_1718_191a_1b1c_1d1e_1f20;
    r.closed_residual_shares = 0x2122_2324_2526_2728_292a_2b2c_2d2e_2f30;
    let mut b = Vec::new();
    r.try_serialize(&mut b).unwrap();
    assert_eq!(b[98], 0xa5);
    assert_eq!(&b[99..115], &r.open_residual.to_le_bytes());
    assert_eq!(&b[115..131], &r.closed_residual.to_le_bytes());
    assert_eq!(&b[131..147], &r.closed_residual_shares.to_le_bytes());
}

/// The open copy-slice residual is USDaf in custody that no trader's cash
/// claims and that is not fee reserve yet: it is subtracted from backing, so
/// it never pays a pending gain.
#[test]
fn free_shares_never_count_the_open_slice_residual_as_free() {
    let mut l = ledger();
    // 100 deposited, 10 fees, 50 of cash: 40 free with no residual.
    assert_eq!(
        free_shares_at_par(100, 10, 50 * S, 0, &l).unwrap(),
        (40 * S) as u128
    );
    // A positive gap leaves the claims 3 lower (the buyer paid 3 more than
    // the seller got); the residual takes those 3 back out of free USDaf.
    l.open_residual = (3 * S) as u128;
    assert_eq!(
        free_shares_at_par(100, 10, 47 * S, 0, &l).unwrap(),
        (40 * S) as u128
    );
    // One numerator unit of residual is one unit less free.
    l.open_residual = 1;
    assert_eq!(
        free_shares_at_par(100, 10, 50 * S, 0, &l).unwrap(),
        (40 * S - 1) as u128
    );
    // A residual at or above what is left clamps to zero, without refusing.
    l.open_residual = (40 * S) as u128;
    assert_eq!(free_shares_at_par(100, 10, 50 * S, 0, &l).unwrap(), 0);
    l.open_residual = (41 * S) as u128;
    assert_eq!(free_shares_at_par(100, 10, 50 * S, 0, &l).unwrap(), 0);
    // A residual beyond i128 refuses rather than wrapping.
    l.open_residual = u128::MAX;
    assert_eq!(code(free_shares_at_par(100, 10, 50 * S, 0, &l)), OVERFLOW);
}

#[test]
fn solvency_floor_does_not_count_the_slice_residual() {
    // Backing 90 covers 80 of cash and 10 of netted-out loss: the floor
    // passes whatever residual the ledger holds, which is not an argument.
    require_solvency_floor(100, 10, 80 * S, 0, 10 * S as u128).unwrap();
    assert_eq!(
        code(require_solvency_floor(
            100,
            10,
            80 * S,
            0,
            10 * S as u128 + 1
        )),
        9100 + 11
    );
}

/// A close books the closed-but-unbooked residual and its own slice's, up to
/// what custody holds beyond every cash claim, the fee reserve and the
/// residual of slices still open; whole atoms, rounded down.
#[test]
fn residual_bookable_is_what_custody_covers() {
    let mut l = ledger();
    // 100 deposited, 10 fees, 80 of cash: 10 of slack.
    l.open_residual = (4 * S) as u128;
    assert_eq!(
        residual_bookable(100, 10, 80 * S, 0, &l, (4 * S) as u128).unwrap(),
        4
    );
    // Custody covers only part: 2 of slack for a residual of 4.
    assert_eq!(
        residual_bookable(100, 10, 88 * S, 0, &l, (4 * S) as u128).unwrap(),
        2
    );
    // None: a residual held in position basis leaves no slack.
    assert_eq!(
        residual_bookable(100, 10, 90 * S, 0, &l, (4 * S) as u128).unwrap(),
        0
    );
    // Below one atom of cover, or of residual, books nothing.
    assert_eq!(
        residual_bookable(100, 10, 90 * S - (S - 1), 0, &l, (4 * S) as u128).unwrap(),
        0
    );
    l.open_residual = (S - 1) as u128;
    assert_eq!(
        residual_bookable(100, 10, 0, 0, &l, (S - 1) as u128).unwrap(),
        0
    );
    // A closed remainder is booked first, with this slice's.
    l.open_residual = (6 * S) as u128;
    l.closed_residual = (2 * S) as u128;
    assert_eq!(
        residual_bookable(100, 10, 80 * S, 0, &l, (4 * S) as u128).unwrap(),
        6
    );
    // Another slice still open is not this close's to book: its 3 are kept
    // out of the slack.
    l.open_residual = (9 * S) as u128;
    assert_eq!(
        residual_bookable(100, 10, 85 * S, 0, &l, (4 * S) as u128).unwrap(),
        2
    );
    // A queued pending gain is backed by the slack too: 10 of slack with 6
    // queued leaves 4 for the residual, and a queue at or above the slack
    // leaves nothing.
    l.open_residual = (4 * S) as u128;
    l.closed_residual = 0;
    l.pending_gain_total = (6 * S) as u128;
    assert_eq!(
        residual_bookable(100, 10, 80 * S, 0, &l, (4 * S) as u128).unwrap(),
        4
    );
    l.pending_gain_total = (8 * S) as u128;
    assert_eq!(
        residual_bookable(100, 10, 80 * S, 0, &l, (4 * S) as u128).unwrap(),
        2
    );
    l.pending_gain_total = (10 * S) as u128;
    assert_eq!(
        residual_bookable(100, 10, 80 * S, 0, &l, (4 * S) as u128).unwrap(),
        0
    );
    l.pending_gain_total = u128::MAX;
    assert_eq!(
        code(residual_bookable(100, 10, 80 * S, 0, &l, (4 * S) as u128)),
        OVERFLOW
    );
    l.pending_gain_total = 0;
    l.open_residual = (9 * S) as u128;
    l.closed_residual = (2 * S) as u128;
    // Fees above the mirror leave nothing.
    assert_eq!(
        residual_bookable(9, 10, 0, 0, &l, (4 * S) as u128).unwrap(),
        0
    );
    // A slice residual beyond the pool's own refuses.
    l.open_residual = (5 * S) as u128;
    assert_eq!(
        code(residual_bookable(100, 10, 0, 0, &l, (4 * S) as u128)),
        OVERFLOW
    );
    l.closed_residual = u128::MAX;
    assert_eq!(code(residual_bookable(100, 10, 0, 0, &l, 1)), OVERFLOW);
}

#[test]
fn tickets_are_issued_in_order_and_paid_only_at_the_head() {
    let mut l = ledger();
    let (mut x, mut y) = (account(), account());
    x.enqueue(&mut l, 10, 0).unwrap();
    y.enqueue(&mut l, 20, 0).unwrap();
    x.enqueue(&mut l, 5, 0).unwrap();
    assert_eq!(
        (l.head_ticket, l.next_ticket, l.pending_gain_total),
        (1, 4, 35)
    );
    assert_eq!(
        x.slots[..2],
        [
            PendingGainSlot {
                ticket: 1,
                amount: 10,
                fee: 0
            },
            PendingGainSlot {
                ticket: 3,
                amount: 5,
                fee: 0
            }
        ]
    );
    assert_eq!(x.head_amount(&l), Some(10));
    assert_eq!(y.head_amount(&l), None);
    // Only the head holder can be paid.
    assert_eq!(code(y.pay_budget(&mut l, 1)), 9100 + 9);
    // A partial payment leaves the ticket at the head.
    assert_eq!(
        x.pay_budget(&mut l, 4).unwrap(),
        HeadPayment {
            fee: 0,
            trader: 4,
            popped: false
        }
    );
    assert_eq!(
        (l.head_ticket, x.slots[0].amount, l.pending_gain_total),
        (1, 6, 31)
    );
    // A budget above the head pays only the head; the rest moves the cursor
    // to y's ticket, and x's later ticket waits.
    assert_eq!(
        x.pay_budget(&mut l, 7).unwrap(),
        HeadPayment {
            fee: 0,
            trader: 6,
            popped: true
        }
    );
    assert_eq!((l.head_ticket, x.slot_count), (2, 1));
    assert_eq!(x.head_amount(&l), None);
    assert_eq!(y.head_amount(&l), Some(20));
    assert!(y.pay_budget(&mut l, 20).unwrap().popped);
    assert_eq!(x.head_amount(&l), Some(5));
    assert!(x.pay_budget(&mut l, 5).unwrap().popped);
    assert_eq!(
        (
            l.head_ticket,
            l.next_ticket,
            l.pending_gain_total,
            x.slot_count
        ),
        (4, 4, 0, 0)
    );
    assert_eq!(
        x.slots,
        [PendingGainSlot::default(); MAX_PENDING_GAIN_SLOTS]
    );
}

#[test]
fn zero_gain_takes_no_ticket_and_a_full_account_overflows() {
    let mut l = ledger();
    let (mut x, mut y) = (account(), account());
    x.enqueue(&mut l, 0, 0).unwrap();
    assert_eq!((x.slot_count, l.next_ticket), (0, 1));
    // Interleaved with another trader, every gain of x needs its own ticket.
    for _ in 0..MAX_PENDING_GAIN_SLOTS {
        x.enqueue(&mut l, 1, 0).unwrap();
        y.enqueue(&mut l, 1, 0).unwrap();
    }
    assert_eq!(x.slot_count as usize, MAX_PENDING_GAIN_SLOTS);
    // A full account never refuses: the gain waits in the overflow, counted
    // in the total, with no ticket and the slots unchanged.
    let slots = x.slots;
    x.enqueue(&mut l, 1, 0).unwrap();
    assert_eq!(
        (
            x.slots,
            x.overflow,
            x.overflow_fee,
            l.next_ticket,
            l.pending_gain_total
        ),
        (slots, 1, 0, 17, 17)
    );
    assert_eq!(
        (x.pending_gain().unwrap(), x.pending_total().unwrap()),
        (9, 9)
    );
}

#[test]
fn a_gain_joins_the_traders_entry_when_it_holds_the_last_ticket() {
    let mut l = ledger();
    let (mut x, mut y) = (account(), account());
    x.enqueue(&mut l, 10, 0).unwrap();
    // Nothing is behind x's ticket: the gain joins it, no ticket is issued.
    x.enqueue(&mut l, 5, 0).unwrap();
    assert_eq!(
        (
            x.slot_count,
            x.slots[0],
            l.next_ticket,
            l.pending_gain_total
        ),
        (
            1,
            PendingGainSlot {
                ticket: 1,
                amount: 15,
                fee: 0
            },
            2,
            15
        )
    );
    // Once someone queues behind it, x's next gain takes a new ticket.
    y.enqueue(&mut l, 7, 0).unwrap();
    x.enqueue(&mut l, 3, 0).unwrap();
    assert_eq!(
        (x.slot_count, x.slots[1], l.next_ticket),
        (
            2,
            PendingGainSlot {
                ticket: 3,
                amount: 3,
                fee: 0
            },
            4
        )
    );
    // A full account still merges into its tail entry instead of refusing.
    let (mut z, mut other) = (account(), account());
    for _ in 0..MAX_PENDING_GAIN_SLOTS {
        other.enqueue(&mut l, 1, 0).unwrap();
        z.enqueue(&mut l, 1, 0).unwrap();
    }
    assert_eq!(z.slot_count as usize, MAX_PENDING_GAIN_SLOTS);
    z.enqueue(&mut l, 2, 0).unwrap();
    assert_eq!(
        (
            z.slot_count as usize,
            z.slots[MAX_PENDING_GAIN_SLOTS - 1].amount
        ),
        (MAX_PENDING_GAIN_SLOTS, 3)
    );
}

#[test]
fn a_tail_entry_from_an_earlier_fill_is_not_merged_into() {
    let mut l = ledger();
    let mut x = account();
    x.enqueue(&mut l, 10, 1).unwrap();
    // A later fill starts at ticket 2: x's tail entry (ticket 1) is the queue's
    // last ticket but predates this fill, so the new gain takes ticket 2.
    let before = (x.clone(), l.clone());
    let from = l.next_ticket;
    x.enqueue(&mut l, 5, from).unwrap();
    assert_eq!(
        (x.slot_count, x.slots[0], x.slots[1]),
        (
            2,
            before.0.slots[0],
            PendingGainSlot {
                ticket: 2,
                amount: 5,
                fee: 0
            }
        )
    );
    assert_eq!((l.next_ticket, l.pending_gain_total), (3, 15));
    // Within that fill, a second gain does join the entry the fill issued.
    x.enqueue(&mut l, 1, 2).unwrap();
    assert_eq!((x.slot_count, x.slots[1].amount, l.next_ticket), (2, 6, 3));
    // A full account whose tail predates the fill overflows instead.
    let mut z = account();
    let mut m = ledger();
    for _ in 0..MAX_PENDING_GAIN_SLOTS {
        account().enqueue(&mut m, 1, 0).unwrap();
        z.enqueue(&mut m, 1, 0).unwrap();
    }
    let tail = z.slots[MAX_PENDING_GAIN_SLOTS - 1].ticket;
    assert_eq!(tail + 1, m.next_ticket);
    let full = (z.slots, m.next_ticket);
    let from = m.next_ticket;
    z.enqueue(&mut m, 2, from).unwrap();
    assert_eq!((z.slots, m.next_ticket, z.overflow), (full.0, full.1, 2));
}

#[test]
fn offset_nets_newest_first_and_keeps_tickets_in_the_queue() {
    let mut l = ledger();
    let (mut x, mut y) = (account(), account());
    x.enqueue(&mut l, 10, 0).unwrap();
    y.enqueue(&mut l, 1, 0).unwrap();
    x.enqueue(&mut l, 4, 0).unwrap();
    l.pending_gain_total -= 1; // leave only x's gains in the total below
    assert_eq!(x.offset(&mut l, 6).unwrap(), 6);
    assert_eq!(
        (
            x.slots[0].amount,
            x.slots[1].amount,
            x.slot_count,
            l.pending_gain_total
        ),
        (8, 0, 2, 8)
    );
    // More than held: nets everything, entries stay at zero.
    assert_eq!(x.offset(&mut l, 100).unwrap(), 8);
    assert_eq!(
        (x.slots[0].amount, x.slot_count, l.pending_gain_total),
        (0, 2, 0)
    );
    // A zero-amount head leaves the queue when paid nothing.
    assert!(x.pay_budget(&mut l, 0).unwrap().popped);
    assert_eq!(l.head_ticket, 2);
    assert_eq!(
        x.slots[0],
        PendingGainSlot {
            ticket: 3,
            amount: 0,
            fee: 0
        }
    );
}

/// x holds every slot (tickets 1, 3, ..., 15), interleaved with y.
fn full(l: &mut FundingSettlementLedger) -> (FundingSettlement, FundingSettlement) {
    let (mut x, mut y) = (account(), account());
    for _ in 0..MAX_PENDING_GAIN_SLOTS {
        x.enqueue(l, 10, 0).unwrap();
        y.enqueue(l, 1, 0).unwrap();
    }
    (x, y)
}

#[test]
fn the_overflow_takes_the_tail_ticket_only_when_a_slot_frees() {
    let mut l = ledger();
    let (mut x, mut y) = full(&mut l);
    // A later fill's gains (merge_from past every ticket) pile into the overflow.
    let from = l.next_ticket;
    x.enqueue(&mut l, 4, from).unwrap();
    x.enqueue(&mut l, 3, from).unwrap();
    assert_eq!(
        (x.overflow, l.next_ticket, l.pending_gain_total),
        (7, 17, 95)
    );
    // Another trader queued meanwhile keeps its place ahead of the overflow.
    let mut z = account();
    z.enqueue(&mut l, 5, from).unwrap();
    assert_eq!(z.slots[0].ticket, 17);
    // x's head (ticket 1) is paid: the slot frees and the overflow joins the
    // back with a fresh ticket, behind z's ticket 17.
    assert_eq!(
        x.pay_budget(&mut l, 100).unwrap(),
        HeadPayment {
            fee: 0,
            trader: 10,
            popped: true
        }
    );
    assert_eq!(
        (x.overflow, x.slot_count as usize),
        (0, MAX_PENDING_GAIN_SLOTS)
    );
    assert_eq!(
        x.slots[MAX_PENDING_GAIN_SLOTS - 1],
        PendingGainSlot {
            ticket: 18,
            amount: 7,
            fee: 0
        }
    );
    assert_eq!(
        (l.head_ticket, l.next_ticket, l.pending_gain_total),
        (2, 19, 90)
    );
    // It is paid only after every earlier ticket: walk the queue.
    let mut order = vec![];
    while l.head_ticket < l.next_ticket {
        for (name, a) in [("x", &mut x), ("y", &mut y), ("z", &mut z)] {
            if a.head(&l).is_some() {
                let t = l.head_ticket;
                a.pay_budget(&mut l, u128::MAX).unwrap();
                order.push((name, t));
            }
        }
    }
    assert_eq!(order.last(), Some(&("x", 18)));
    assert_eq!(
        order.iter().map(|o| o.1).collect::<Vec<_>>(),
        (2..=18).collect::<Vec<_>>()
    );
    assert_eq!(l.pending_gain_total, 0);
}

#[test]
fn netting_consumes_the_overflow_first() {
    let mut l = ledger();
    let (mut x, _) = full(&mut l);
    let from = l.next_ticket;
    x.enqueue(&mut l, 6, from).unwrap();
    x.overflow_fee = 2 * S as u128; // a fee part is never netted
    l.pending_gain_total += 2 * S as u128;
    assert_eq!(x.offset(&mut l, 4).unwrap(), 4);
    assert_eq!((x.overflow, x.slots[7].amount), (2, 10));
    assert_eq!(x.offset(&mut l, 5).unwrap(), 5);
    assert_eq!(
        (x.overflow, x.overflow_fee, x.slots[7].amount),
        (0, 2 * S as u128, 7)
    );
    assert_eq!(l.pending_gain_total, 2 * S as u128 + 8 * 10 + 6 - 9 + 8);
}

#[test]
fn a_fee_part_is_paid_first_and_in_whole_atoms() {
    let s = S as u128;
    let mut l = ledger();
    let mut x = account();
    x.enqueue(&mut l, 10 * s, 1).unwrap();
    assert_eq!(x.fee_place(10 * s), Some(FeePlace::Slot(0)));
    assert_eq!(x.fee_place(10 * s + 1), None);
    // A fee that is not whole atoms, above the trader part, or at a place
    // that holds no entry, is refused.
    let before = x.clone();
    assert_eq!(code(x.defer_fee(FeePlace::Slot(0), s + 1)), OVERFLOW);
    assert_eq!(code(x.defer_fee(FeePlace::Slot(0), 11 * s)), OVERFLOW);
    assert_eq!(code(x.defer_fee(FeePlace::Slot(1), s)), OVERFLOW);
    assert_eq!(code(x.defer_fee(FeePlace::Overflow, s)), OVERFLOW);
    assert_eq!(x, before);
    x.defer_fee(FeePlace::Slot(0), 3 * s).unwrap();
    assert_eq!(
        x.slots[0],
        PendingGainSlot {
            ticket: 1,
            amount: 7 * s,
            fee: 3 * s
        }
    );
    assert_eq!(
        (
            x.pending_gain().unwrap(),
            x.pending_total().unwrap(),
            l.pending_gain_total
        ),
        (7 * s, 10 * s, 10 * s)
    );
    // 1.5 atoms of budget pays 1 atom of fee and nothing to the trader.
    assert_eq!(
        x.pay_budget(&mut l, s + s / 2).unwrap(),
        HeadPayment {
            fee: s,
            trader: 0,
            popped: false
        }
    );
    // The rest of the fee first, then the trader.
    assert_eq!(
        x.pay_budget(&mut l, 4 * s).unwrap(),
        HeadPayment {
            fee: 2 * s,
            trader: 2 * s,
            popped: false
        }
    );
    assert_eq!(
        x.slots[0],
        PendingGainSlot {
            ticket: 1,
            amount: 5 * s,
            fee: 0
        }
    );
    assert_eq!(l.pending_gain_total, 5 * s);
    // Netting touches only the trader part; a fee-only head stays queued.
    let mut y = account();
    y.enqueue(&mut l, 4 * s, 2).unwrap();
    y.defer_fee(FeePlace::Slot(0), s).unwrap();
    x.pay_budget(&mut l, 5 * s).unwrap();
    assert_eq!(y.net_head(&mut l, 100 * s).unwrap(), 3 * s);
    assert_eq!((y.slot_count, y.slots[0].fee, l.head_ticket), (1, s, 2));
    assert_eq!(
        y.pay_budget(&mut l, s).unwrap(),
        HeadPayment {
            fee: s,
            trader: 0,
            popped: true
        }
    );
    assert_eq!((l.head_ticket, l.pending_gain_total), (3, 0));
}

#[test]
fn a_fee_waits_in_the_newest_entry_that_can_hold_all_of_it() {
    let s = S as u128;
    let mut l = ledger();
    let mut x = account();
    assert_eq!(
        (x.fee_place(s), x.newest_place()),
        (None, None),
        "no entry, no place"
    );
    for (k, amount) in [10 * s, 2 * s, 5 * s, 3 * s].into_iter().enumerate() {
        let from = l.next_ticket;
        x.enqueue(&mut l, amount, from).unwrap();
        assert_eq!(x.slots[k].ticket, 1 + k as u64);
    }
    assert_eq!(x.newest_place(), Some(FeePlace::Slot(3)));
    // The newest entry that fits, never one behind a newer fit, never split.
    assert_eq!(x.fee_place(3 * s), Some(FeePlace::Slot(3)));
    assert_eq!(x.fee_place(4 * s), Some(FeePlace::Slot(2)));
    assert_eq!(x.fee_place(6 * s), Some(FeePlace::Slot(0)));
    assert_eq!(
        x.fee_place(11 * s),
        None,
        "20 units queued, but no single entry holds 11"
    );
    let before = x.clone();
    x.defer_fee(FeePlace::Slot(2), 4 * s).unwrap();
    let mut expected = before.clone();
    expected.slots[2] = PendingGainSlot {
        ticket: 3,
        amount: s,
        fee: 4 * s,
    };
    assert_eq!(
        x, expected,
        "only that entry changes; tickets and order stay"
    );
    assert_eq!(
        (
            x.pending_gain().unwrap(),
            x.pending_total().unwrap(),
            l.pending_gain_total
        ),
        (16 * s, 20 * s, 20 * s)
    );
    // With an overflow, it is checked first; one too small is passed over.
    let (mut y, _) = full(&mut l);
    let from = l.next_ticket;
    y.enqueue(&mut l, 5 * s, from).unwrap();
    assert_eq!(
        (y.newest_place(), y.fee_place(5 * s)),
        (Some(FeePlace::Overflow), Some(FeePlace::Overflow))
    );
    assert_eq!(
        y.fee_place(5 * s + 1),
        None,
        "the slots hold 10 cash units each"
    );
    y.overflow = 0;
    y.overflow_fee = s;
    assert_eq!(
        (y.newest_place(), y.fee_place(10)),
        (
            Some(FeePlace::Overflow),
            Some(FeePlace::Slot(MAX_PENDING_GAIN_SLOTS - 1))
        )
    );
}

#[test]
fn a_fee_deferred_into_the_overflow_moves_with_it() {
    let s = S as u128;
    let mut l = ledger();
    let (mut x, _) = full(&mut l);
    let from = l.next_ticket;
    x.enqueue(&mut l, 5 * s, from).unwrap();
    assert_eq!(x.fee_place(5 * s), Some(FeePlace::Overflow));
    x.defer_fee(FeePlace::Overflow, 2 * s).unwrap();
    assert_eq!((x.overflow, x.overflow_fee), (3 * s, 2 * s));
    x.pay_budget(&mut l, 10).unwrap();
    assert_eq!(
        x.slots[MAX_PENDING_GAIN_SLOTS - 1],
        PendingGainSlot {
            ticket: from,
            amount: 3 * s,
            fee: 2 * s
        }
    );
    assert_eq!((x.overflow, x.overflow_fee), (0, 0));
}

#[test]
fn reconcile_loss_replaces_the_recorded_loss() {
    let mut l = ledger();
    let (mut x, mut y) = (account(), account());
    x.reconcile_loss(&mut l, 7).unwrap();
    y.reconcile_loss(&mut l, 5).unwrap();
    assert_eq!((x.recorded_loss, l.pending_loss_total), (7, 12));
    x.reconcile_loss(&mut l, 2).unwrap();
    assert_eq!(l.pending_loss_total, 7);
    x.reconcile_loss(&mut l, 0).unwrap();
    assert_eq!((x.recorded_loss, l.pending_loss_total), (0, 5));
    // A corrupt mirror larger than the total refuses.
    y.recorded_loss = 6;
    assert_eq!(code(y.reconcile_loss(&mut l, 0)), OVERFLOW);
}

#[test]
fn free_shares_exclude_cash_claims_and_fees_but_not_queued_gains() {
    let mut l = ledger();
    // 100 deposited, 10 fee reserve: backing 90 USDaf; 50 of positive cash.
    // Queued gains are unpaid entitlements, not claims: they do not reduce it.
    l.pending_gain_total = (30 * S) as u128;
    assert_eq!(
        free_shares_at_par(100, 10, 50 * S, 0, &l).unwrap(),
        (40 * S) as u128
    );
    // Uncovered losses are netted out of aggregate cash, so they are added back.
    l.pending_loss_total = 15 * S as u128;
    assert_eq!(
        free_shares_at_par(100, 10, 50 * S, 0, &l).unwrap(),
        (25 * S) as u128
    );
    // Positive carry rounds the claims up by one unit; negative carry is ignored.
    assert_eq!(
        free_shares_at_par(100, 10, 50 * S, 1, &l).unwrap(),
        (25 * S - 1) as u128
    );
    assert_eq!(
        free_shares_at_par(100, 10, 50 * S, -999_999, &l).unwrap(),
        (25 * S) as u128
    );
    // Claims above backing clamp to zero.
    assert_eq!(free_shares_at_par(100, 10, 95 * S, 0, &l).unwrap(), 0);
    // A fee reserve above the mirror leaves nothing free, without refusing.
    assert_eq!(free_shares_at_par(10, 11, 0, 0, &l).unwrap(), 0);
    assert_eq!(
        free_shares_at_par(0, u64::MAX, -(50 * S), 0, &l).unwrap(),
        0
    );
}

#[test]
fn free_shares_extremes() {
    let mut l = ledger();
    // The largest custody mirror with no claims is free in full.
    assert_eq!(
        free_shares_at_par(u64::MAX, 0, 0, 0, &l).unwrap(),
        u128::from(u64::MAX) * S as u128
    );
    assert_eq!(free_shares_at_par(u64::MAX, u64::MAX, 0, 0, &l).unwrap(), 0);
    // Negative aggregate carry is never netted against claims (conservative):
    // the most negative carry frees nothing more than zero carry.
    assert_eq!(
        free_shares_at_par(100, 0, 40 * S, -(S - 1), &l).unwrap(),
        free_shares_at_par(100, 0, 40 * S, 0, &l).unwrap()
    );
    // Negative aggregate cash (losses not yet recorded) is added back only
    // through the recorded loss.
    l.pending_loss_total = (60 * S) as u128;
    assert_eq!(
        free_shares_at_par(100, 0, -(60 * S), 0, &l).unwrap(),
        (100 * S) as u128
    );
    // A recorded loss beyond i128 refuses rather than wrapping.
    l.pending_loss_total = u128::MAX;
    assert_eq!(code(free_shares_at_par(100, 0, 0, 0, &l)), OVERFLOW);
}

#[test]
fn solvency_floor_boundary() {
    // Backing 90 USDaf covers 80 of cash plus 10 of netted-out loss exactly.
    require_solvency_floor(100, 10, 80 * S, 0, 10 * S as u128).unwrap();
    assert_eq!(
        code(require_solvency_floor(100, 10, 80 * S, 1, 10 * S as u128)),
        9100 + 11
    );
    assert_eq!(
        code(require_solvency_floor(
            100,
            10,
            80 * S + 1,
            0,
            10 * S as u128
        )),
        9100 + 11
    );
    assert_eq!(code(require_solvency_floor(9, 10, 0, 0, 0)), 9100 + 11);
    // The largest mirror, no claims; and negative carry gives no extra room.
    require_solvency_floor(u64::MAX, 0, 0, 0, 0).unwrap();
    assert_eq!(
        code(require_solvency_floor(
            90,
            0,
            80 * S + 1,
            -(S - 1),
            10 * S as u128
        )),
        9100 + 11
    );
    // Every unit of recorded loss is a unit of claim the mirror must back.
    assert_eq!(
        code(require_solvency_floor(
            100,
            10,
            80 * S,
            0,
            10 * S as u128 + 1
        )),
        9100 + 11
    );
}

#[test]
fn exact_debt_rounds_up_and_counts_carry() {
    assert_eq!(exact_debt(0, 0).unwrap(), 0);
    assert_eq!(exact_debt(5, -(S - 1)).unwrap(), 0);
    assert_eq!(exact_debt(0, -1).unwrap(), 1);
    assert_eq!(exact_debt(-3, 0).unwrap(), 3);
    assert_eq!(exact_debt(-3, -1).unwrap(), 4);
    assert_eq!(exact_debt(-3, 1).unwrap(), 3);
    // The extremes of i128 with normalized carry need no scaling.
    assert_eq!(exact_debt(i128::MIN, -1).unwrap(), (1u128 << 127) + 1);
    assert_eq!(exact_debt(i128::MAX, -(S - 1)).unwrap(), 0);
    // Unnormalized carry takes the exact path: -1 unit and -(S + 1) carry owe
    // 2S + 1, rounded up to 3 units.
    assert_eq!(exact_debt(-1, -(S + 1)).unwrap(), 3);
    assert_eq!(exact_debt(2, -(S + 1)).unwrap(), 0);
    assert_eq!(code(exact_debt(i128::MIN, -S)), OVERFLOW);
}

fn portfolio(
    modes: [u8; 8],
    cash: [i128; 8],
    count: u8,
) -> crate::state::funding::FundingPortfolio {
    let mut p: crate::state::funding::FundingPortfolio = bytemuck_zeroed();
    p.state.position_count = count;
    p.state.position_margin_modes = modes;
    p.state.isolated_cash_numerators = cash;
    for i in 0..8 {
        p.state.positions[i].market = Pubkey::new_from_array([i as u8 + 1; 32]);
    }
    p
}

fn bytemuck_zeroed() -> crate::state::funding::FundingPortfolio {
    let data = vec![0u8; crate::state::funding::FundingPortfolio::LEN];
    let mut slice = &data[8..];
    anchor_lang::AnchorDeserialize::deserialize(&mut slice).unwrap()
}

#[test]
fn trader_loss_counts_cross_and_every_isolated_compartment() {
    // Cross owes 2; compartments: isolated -5 (carry -1), isolated +7, a cross
    // slot holding stale isolated cash (ignored), isolated -1 past the count.
    let p = portfolio([1, 1, 0, 0, 1, 0, 0, 0], [-5, 7, -9, 0, -1, 0, 0, 0], 3);
    let carry = [-1, 0, 0, 0, 0, 0, 0, 0];
    assert_eq!(trader_loss(-2, 0, &p, Some(&carry), None).unwrap(), 2 + 6);
    // Skipping the first market leaves it to the caller.
    let first = p.state.positions[0].market;
    assert_eq!(
        trader_loss(-2, 0, &p, Some(&carry), Some(first)).unwrap(),
        2
    );
    // Without the carry companion each compartment owes the most carry it can.
    assert_eq!(trader_loss(0, 0, &p, None, None).unwrap(), 6);
    let flat = portfolio([1, 0, 0, 0, 0, 0, 0, 0], [0; 8], 1);
    assert_eq!(trader_loss(0, 0, &flat, None, None).unwrap(), 1);
    assert_eq!(trader_loss(0, 0, &flat, Some(&[0; 8]), None).unwrap(), 0);
    // A corrupt position count refuses.
    let bad = portfolio([0; 8], [0; 8], 9);
    assert_eq!(code(trader_loss(0, 0, &bad, None, None)), 9100 + 7);
}

#[test]
fn bound_checks_refuse_every_mismatch() {
    let pool = Pubkey::new_unique();
    let trader = Pubkey::new_unique();
    let (key, bump) = Pubkey::find_program_address(
        &[FUNDING_SETTLEMENT_SEED, pool.as_ref(), trader.as_ref()],
        &crate::ID,
    );
    let mut s = account();
    s.pool = pool;
    s.trader_account = trader;
    s.bump = bump;
    s.require_bound(key, pool, 7, trader).unwrap();
    let binding = 9100 + 7;
    assert_eq!(
        code(s.require_bound(Pubkey::new_unique(), pool, 7, trader)),
        binding
    );
    assert_eq!(code(s.require_bound(key, pool, 8, trader)), binding);
    assert_eq!(
        code(s.require_bound(key, Pubkey::new_unique(), 7, trader)),
        binding
    );
    assert_eq!(
        code(s.require_bound(key, pool, 7, Pubkey::new_unique())),
        binding
    );
    let mut v = s.clone();
    v.version = 2;
    assert_eq!(code(v.require_bound(key, pool, 7, trader)), binding);
    let mut v = s.clone();
    v.slot_count = 9;
    assert_eq!(code(v.require_bound(key, pool, 7, trader)), binding);
    // An overflow while a slot is free is refused; with every slot taken it binds.
    let mut v = s.clone();
    v.overflow = 1;
    assert_eq!(code(v.require_bound(key, pool, 7, trader)), binding);
    v.slot_count = MAX_PENDING_GAIN_SLOTS as u8;
    v.require_bound(key, pool, 7, trader).unwrap();
    // An overflow fee part that is not whole atoms (all slots taken, so only it differs).
    let mut v = s.clone();
    v.slot_count = MAX_PENDING_GAIN_SLOTS as u8;
    v.overflow_fee = BASE_SCALE as u128;
    v.require_bound(key, pool, 7, trader).unwrap();
    v.overflow_fee = BASE_SCALE as u128 + 1;
    assert_eq!(code(v.require_bound(key, pool, 7, trader)), binding);
    // A slot fee part that is not whole atoms.
    let mut v = s.clone();
    v.slot_count = 1;
    v.slots[0] = PendingGainSlot {
        ticket: 1,
        amount: 0,
        fee: BASE_SCALE as u128,
    };
    v.require_bound(key, pool, 7, trader).unwrap();
    v.slots[0].fee = 1;
    assert_eq!(code(v.require_bound(key, pool, 7, trader)), binding);
    let (lkey, lbump) =
        Pubkey::find_program_address(&[FUNDING_SETTLEMENT_LEDGER_SEED, pool.as_ref()], &crate::ID);
    let mut l = ledger();
    l.pool = pool;
    l.bump = lbump;
    l.require_bound(lkey, pool, 7).unwrap();
    assert_eq!(code(l.require_bound(key, pool, 7)), binding);
    assert_eq!(code(l.require_bound(lkey, pool, 6)), binding);
    let mut u = l.clone();
    u.units = 2;
    assert_eq!(code(u.require_bound(lkey, pool, 7)), binding);
}

/// The head paid at a rate other than par: the fee part's whole-atom
/// rounding is the trader's (the fee comes out of the trader's gain), so
/// the pool never pays more shares for a head than its value rounded down.
mod at_a_rate {
    use super::*;
    use crate::math::share_ledger::{atoms_value_ceil, fee_atoms};

    const R105: u64 = 1_050_000_000;
    use crate::math::share_ledger::ATOM;

    fn head(amount: u128, fee: u128) -> (FundingSettlement, FundingSettlementLedger) {
        let mut l = ledger();
        let mut x = account();
        x.enqueue(&mut l, amount + fee, 1).unwrap();
        if fee != 0 {
            x.defer_fee(FeePlace::Slot(0), fee).unwrap();
        }
        (x, l)
    }

    /// Share units the pool's free shares lose for a payment.
    fn shares_out(p: &HeadPaid) -> u128 {
        u128::from(p.fee.atoms) * ATOM + p.own.cost + p.cross.cost
    }

    /// A 1-atom fee part at 1.05 costs the reserve one whole atom (worth
    /// 1.05 USD atoms); the 0.05 above the fee comes out of the trader
    /// part, so the head as a whole costs floor((fee + gain) / R) shares.
    #[test]
    fn a_one_atom_fee_part_rounds_against_the_trader() {
        let (gain, fee) = (100 * ATOM, ATOM);
        let (mut x, mut l) = head(gain, fee);
        let p = x
            .pay_head(&mut l, 1_000 * ATOM, R105, PayInto::Shares)
            .unwrap();
        assert_eq!(
            p.fee,
            crate::math::share_ledger::FeePaid { usd: fee, atoms: 1 }
        );
        let rounding = atoms_value_ceil(1, R105).unwrap() - fee;
        assert_eq!(rounding, 50_000);
        assert_eq!(p.rounding, rounding);
        // floor(101 / 1.05) atoms of shares in all, one of them the fee's.
        assert_eq!(p.cross.credit, 96_190_476 - ATOM);
        assert_eq!(
            shares_out(&p),
            (gain + fee) * 1_000_000_000 / u128::from(R105)
        );
        assert_eq!(p.trader().unwrap(), gain);
        assert!(p.popped);
        assert_eq!(l.pending_gain_total, 0);
    }

    /// Whatever the fee part, the trader part and the rate, a head paid in
    /// full whose trader part can bear the rounding never costs more shares
    /// than its value rounded down, one whose trader part cannot gives all
    /// of it, and the queue falls by exactly the head.
    #[test]
    fn a_full_head_never_costs_more_than_its_value() {
        let mut reached_small = false;
        for r in [
            950_000_000u64,
            1_000_000_001,
            1_050_000_000,
            1_060_000_000,
            1_999_999_999,
        ] {
            for fee_atoms_part in [1u128, 2, 3, 7, 1_000] {
                for gain in [ATOM, 3 * ATOM / 2, 100 * ATOM + 1, 123_456_789_012] {
                    let fee = fee_atoms_part * ATOM;
                    let (mut x, mut l) = head(gain, fee);
                    let p = x
                        .pay_head(&mut l, u128::from(u64::MAX), r, PayInto::Shares)
                        .unwrap();
                    assert!(p.popped);
                    assert_eq!(p.fee.atoms, fee_atoms(fee, r).unwrap());
                    let rounding = atoms_value_ceil(p.fee.atoms, r).unwrap() - fee;
                    if gain >= rounding {
                        assert_eq!(p.rounding, rounding);
                        assert!(
                            shares_out(&p) <= (gain + fee) * 1_000_000_000 / u128::from(r),
                            "r {r} fee {fee} gain {gain}: {p:?}"
                        );
                    } else {
                        // Reached near R = 2, where one share atom is worth
                        // almost two USD atoms, so the rounding can exceed a
                        // one-atom trader part: the whole trader part goes;
                        // the rest of the rounding (under one atom) stays on
                        // the pool.
                        assert_eq!((p.rounding, p.cross.credit), (gain, 0));
                        reached_small = true;
                    }
                    assert_eq!(l.pending_gain_total, 0);
                }
            }
        }
        assert!(
            reached_small,
            "no case had a trader part below the rounding"
        );
    }

    /// A trader part smaller than the rounding gives all of it; the rest of
    /// the rounding (under one atom) stays on the pool, as it would for a
    /// fee-only head.
    #[test]
    fn a_trader_part_below_the_rounding_gives_all_of_it() {
        let (mut x, mut l) = head(10_000, ATOM);
        let p = x
            .pay_head(&mut l, 1_000 * ATOM, R105, PayInto::Shares)
            .unwrap();
        assert_eq!((p.rounding, p.cross.credit, p.fee.atoms), (10_000, 0, 1));
        assert!(p.popped);
        let (mut x, mut l) = head(0, ATOM);
        let p = x
            .pay_head(&mut l, 1_000 * ATOM, R105, PayInto::Shares)
            .unwrap();
        assert_eq!((p.rounding, p.cross.credit, p.fee.atoms), (0, 0, 1));
        assert!(p.popped);
    }

    /// With too few free shares for the trader part, the rounding is still
    /// taken first and the free shares pay the rest by their value.
    #[test]
    fn a_partial_trader_payment_still_bears_the_rounding() {
        let (mut x, mut l) = head(100 * ATOM, ATOM);
        // One atom for the fee and ten for the trader part.
        let p = x
            .pay_head(&mut l, 11 * ATOM, R105, PayInto::Shares)
            .unwrap();
        assert_eq!(p.fee.atoms, 1);
        assert_eq!(p.rounding, 50_000);
        assert_eq!(p.cross.credit, 10 * ATOM);
        assert_eq!(p.cross.usd, 10_500_000);
        assert_eq!(x.slots[0].amount, 100 * ATOM - 50_000 - 10_500_000);
        assert!(!p.popped);
        assert_eq!(l.pending_gain_total, x.slots[0].amount);
    }

    /// Into a compartment (USD), the rounding comes out of the fill's own
    /// gain first.
    #[test]
    fn into_a_compartment_the_rounding_comes_out_of_the_own_gain() {
        let (mut x, mut l) = head(100 * ATOM, ATOM);
        let p = x
            .pay_head(
                &mut l,
                1_000 * ATOM,
                R105,
                PayInto::Compartment { own: 60 * ATOM },
            )
            .unwrap();
        assert_eq!(p.rounding, 50_000);
        assert_eq!(p.own.credit, 60 * ATOM - 50_000);
        assert_eq!(p.cross.usd, 40 * ATOM);
        assert_eq!(p.trader().unwrap(), 100 * ATOM);
        assert!(p.popped);
    }

    /// At par the rounding is always zero: every existing number holds.
    #[test]
    fn at_par_there_is_no_rounding() {
        let (mut x, mut l) = head(100 * ATOM, 3 * ATOM);
        let p = x
            .pay_head(&mut l, 1_000 * ATOM, PAR, PayInto::Shares)
            .unwrap();
        assert_eq!(
            (p.rounding, p.fee.atoms, p.cross.credit),
            (0, 3, 100 * ATOM)
        );
    }

    /// `reduce_head` clears only what the head holds, and the trader part
    /// only once the fee part is clear: anything else is an arithmetic
    /// fault of the caller (`MathOverflow`), refused before any write.
    #[test]
    fn reduce_head_refuses_more_than_the_head() {
        let (x, l) = head(10 * ATOM, 2 * ATOM);
        for (fee, trader) in [
            (3 * ATOM, 0),
            (0, 11 * ATOM),
            (ATOM, ATOM),
            (2 * ATOM, 10 * ATOM + 1),
        ] {
            let (mut y, mut m) = (x.clone(), l.clone());
            assert_eq!(code(y.reduce_head(&mut m, fee, trader)), OVERFLOW);
            assert_eq!((y, m), (x.clone(), l.clone()));
        }
        // Not the head holder.
        let (mut y, mut m) = (account(), l.clone());
        assert_eq!(
            y.reduce_head(&mut m, 0, 0).unwrap_err(),
            error!(SettlementError::NotQueueHead)
        );
        let (mut y, mut m) = (x.clone(), l.clone());
        assert!(y.reduce_head(&mut m, 2 * ATOM, 10 * ATOM).unwrap());
        assert_eq!(m.pending_gain_total, 0);
    }
}
