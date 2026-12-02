use super::*;
use crate::instructions::settlement::clearing_funding_fees::{FeeRole, FeeSchedule};
use crate::state::{PendingGainSlot, FUNDING_SETTLEMENT_VERSION, MAX_PENDING_GAIN_SLOTS};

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

const S: i128 = crate::clearing::BASE_SCALE;

fn settlement() -> FundingSettlement {
    FundingSettlement {
        version: FUNDING_SETTLEMENT_VERSION,
        units: 1,
        epoch: 7,
        pool: Pubkey::default(),
        trader_account: Pubkey::new_unique(),
        recorded_loss: 0,
        slot_count: 0,
        slots: [PendingGainSlot::default(); MAX_PENDING_GAIN_SLOTS],
        overflow: 0,
        overflow_fee: 0,
        bump: 255,
    }
}

/// `deposited` USDaf in custody, no fees, empty queue.
fn state(deposited: u64) -> PhaseState {
    *PhaseState::boxed(
        &settlement(),
        &settlement(),
        &FundingSettlementLedger {
            version: FUNDING_SETTLEMENT_VERSION,
            units: 1,
            epoch: 7,
            pool: Pubkey::default(),
            pending_gain_total: 0,
            pending_loss_total: 0,
            next_ticket: 1,
            head_ticket: 1,
            bump: 255,
            open_residual: 0,
            closed_residual: 0,
            closed_residual_shares: 0,
        },
        deposited,
        0,
        PAR,
    )
}

fn cash(dollars: i128) -> FundingCashState {
    FundingCashState {
        cash_numerator: dollars * S,
        remainder: 0,
    }
}

/// Runs both phases on two cross legs whose kernel moved cash from `before`
/// to `after`, with `total` the pool aggregate after the kernel, under the
/// settlement policy.
fn run(ph: &mut PhaseState, before: [i128; 2], after: [i128; 2], total: i128) -> ([i128; 2], i128) {
    run_with(ph, before, after, total, NET_LOSS_AGAINST_OWN_GAIN)
}

/// `run` with the loss-netting switch off.
fn run_no_netting(
    ph: &mut PhaseState,
    before: [i128; 2],
    after: [i128; 2],
    total: i128,
) -> ([i128; 2], i128) {
    run_with(ph, before, after, total, false)
}

/// `run` with the loss-netting switch on.
fn run_netting(
    ph: &mut PhaseState,
    before: [i128; 2],
    after: [i128; 2],
    total: i128,
) -> ([i128; 2], i128) {
    run_with(ph, before, after, total, true)
}

fn run_with(
    ph: &mut PhaseState,
    before: [i128; 2],
    after: [i128; 2],
    total: i128,
    net_own_gain: bool,
) -> ([i128; 2], i128) {
    let (mut m, mut t) = (cash(after[0]), cash(after[1]));
    let mut totals = FundingTotals {
        cash_numerator: total * S,
        remainder: 0,
    };
    {
        let mut ms = SideCash {
            before: cash(before[0]),
            selected: &mut m,
            cross: None,
        };
        let mut ts = SideCash {
            before: cash(before[1]),
            selected: &mut t,
            cross: None,
        };
        record_with(ph, [&mut ms, &mut ts], &mut totals, net_own_gain).unwrap();
        pay(ph, [&mut ms, &mut ts], &mut totals).unwrap();
    }
    (
        [m.cash_numerator / S, t.cash_numerator / S],
        totals.cash_numerator / S,
    )
}

#[test]
fn a_loser_paying_in_the_same_fill_backs_the_winner_in_full() {
    // 200 deposited; maker wins 10, taker loses 10.
    let mut ph = state(200);
    let (c, total) = run(&mut ph, [100, 100], [110, 90], 200);
    assert_eq!((c, total), ([110, 90], 200));
    assert_eq!(
        (ph.report.pnl, ph.report.paid),
        ([10 * S, -10 * S], [10 * S as u128, 0])
    );
    assert_eq!(
        (
            ph.ledger.pending_gain_total,
            ph.ledger.head_ticket,
            ph.ledger.next_ticket
        ),
        (0, 2, 2)
    );
}

/// A path running at an Alarm reading holds queued gains: the same fill
/// as above records the winner's gain and the loser's payment, but pays
/// nothing; the gain stays queued at the head for a Valid reading.
#[test]
fn held_gains_stay_queued_while_the_loss_settles() {
    let mut ph = state(200);
    ph.hold_gains = true;
    let (c, total) = run(&mut ph, [100, 100], [110, 90], 200);
    assert_eq!((c[1], total), (90, 190));
    assert_eq!(c[0], 100, "the winner's cash is not credited");
    assert_eq!(ph.report.paid, [0, 0]);
    assert_eq!(ph.rated.paid_shares, [0, 0]);
    assert_eq!(
        (
            ph.ledger.pending_gain_total,
            ph.ledger.head_ticket,
            ph.ledger.next_ticket
        ),
        (10 * S as u128, 1, 2)
    );
}

#[test]
fn a_winner_ahead_of_its_loser_stays_pending() {
    // The maker realises 10 before any loser has paid: no free USDaf.
    let mut ph = state(200);
    let (c, total) = run(&mut ph, [100, 100], [110, 100], 210);
    assert_eq!((c, total), ([100, 100], 200));
    assert_eq!(ph.maker.pending_gain().unwrap(), (10 * S) as u128);
    assert_eq!((ph.ledger.head_ticket, ph.ledger.next_ticket), (1, 2));
    // A later fill in which the same maker is a party, after a loser paid 4:
    // the maker holds the head and is paid what is free.
    let (c, total) = run(&mut ph, [100, 100], [100, 96], 196);
    assert_eq!((c, total), ([104, 96], 200));
    assert_eq!(ph.maker.pending_gain().unwrap(), (6 * S) as u128);
    assert_eq!(ph.ledger.head_ticket, 1);
}

#[test]
fn a_new_winner_never_jumps_an_older_pending_gain() {
    let mut ph = state(200);
    // An older ticket held by someone else, worth 10.
    let mut other = settlement();
    other.enqueue(&mut ph.ledger, 10 * S as u128, 0).unwrap();
    // Maker wins 10, taker loses 10 in the same fill: the 10 the taker paid is
    // held back for the older ticket.
    let (c, _) = run(&mut ph, [100, 100], [110, 90], 210);
    assert_eq!(c, [100, 90]);
    assert_eq!(
        ph.maker.slots[0],
        PendingGainSlot {
            ticket: 2,
            amount: (10 * S) as u128,
            fee: 0
        }
    );
    assert_eq!(ph.report.paid, [0, 0]);
}

#[test]
fn a_new_gain_is_queued_and_paid_in_fifo_order_not_netted_against_the_traders_loss() {
    // With the netting switch off.
    let mut ph = state(200);
    ph.maker
        .reconcile_loss(&mut ph.ledger, (4 * S) as u128)
        .unwrap();
    // Maker was at -4 and gains 10; taker loses 10. The gain is queued whole
    // (ticket 1, the head) and Phase 3 pays all 10 from free USDaf, which
    // then covers the loss in cash: free was 200 - (182 + 4) = 14.
    let (c, total) = run_no_netting(&mut ph, [-4, 100], [6, 90], 192);
    assert_eq!((c, total), ([6, 90], 192));
    assert_eq!(ph.report.paid, [(10 * S) as u128, 0]);
    assert_eq!(
        (
            ph.maker.slot_count,
            ph.ledger.pending_gain_total,
            ph.ledger.head_ticket,
            ph.ledger.next_ticket
        ),
        (0, 0, 2, 2)
    );
    // Phase 1 recorded the loss of 4 as still owed; the fill's final
    // reconcile (from committed cash) clears it.
    assert_eq!(ph.maker.recorded_loss, (4 * S) as u128);
    reconcile(&mut ph, [0, 0]).unwrap();
    assert_eq!(ph.ledger.pending_loss_total, 0);
}

#[test]
fn a_new_gain_behind_another_head_stays_queued_and_the_loss_stays_pending() {
    // With the netting switch off.
    let mut ph = state(200);
    // A third trader holds the head (ticket 1).
    let mut other = settlement();
    other.enqueue(&mut ph.ledger, 1, 0).unwrap();
    ph.first_ticket = ph.ledger.next_ticket;
    ph.maker
        .reconcile_loss(&mut ph.ledger, (4 * S) as u128)
        .unwrap();
    let (c, total) = run_no_netting(&mut ph, [-4, 100], [6, 90], 192);
    // The gain does not pay the maker's own loss: cash stays -4, the 10 waits
    // at ticket 2 and nothing is paid.
    assert_eq!((c, total), ([-4, 90], 182));
    assert_eq!(ph.report.paid, [0, 0]);
    assert_eq!(
        ph.maker.slots[0],
        PendingGainSlot {
            ticket: 2,
            amount: (10 * S) as u128,
            fee: 0
        }
    );
    assert_eq!(
        (
            ph.ledger.pending_gain_total,
            ph.ledger.pending_loss_total,
            ph.maker.recorded_loss
        ),
        ((10 * S + 1) as u128, (4 * S) as u128, (4 * S) as u128)
    );
    // Conservation: the 10 left cash for the queue, and positive cash claims
    // (aggregate plus uncovered loss) are unchanged at 186.
    assert_eq!(total * S + (4 * S), 186 * S);
}

#[test]
fn a_gain_first_nets_the_traders_own_loss() {
    // With the netting switch on.
    let mut ph = state(200);
    ph.maker
        .reconcile_loss(&mut ph.ledger, (4 * S) as u128)
        .unwrap();
    // Maker was at -4 and gains 10; taker loses 10.
    let (c, _) = run_netting(&mut ph, [-4, 100], [6, 90], 192);
    assert_eq!(c, [6, 90]);
    assert_eq!(
        (ph.ledger.pending_loss_total, ph.maker.recorded_loss),
        (0, 0)
    );
    assert_eq!(ph.report.paid, [(6 * S) as u128, 0]);
}

/// The taker holds a queued gain of 3 behind a third trader's head ticket,
/// so the gain is not payable in this fill.
fn queued_behind_another_head() -> PhaseState {
    let mut ph = state(200);
    ph.taker.enqueue(&mut ph.ledger, 3 * S as u128, 0).unwrap();
    ph.ledger.head_ticket = 1;
    let mut other = settlement();
    other.enqueue(&mut ph.ledger, 1, 0).unwrap();
    std::mem::swap(&mut ph.taker.slots[0].ticket, &mut other.slots[0].ticket);
    ph
}

#[test]
fn a_loss_beyond_cash_stays_pending_and_the_traders_own_gain_stays_queued() {
    // With the netting switch off.
    let mut ph = queued_behind_another_head();
    let slot = ph.taker.slots[0];
    let gains = ph.ledger.pending_gain_total;
    // Taker had 5 and loses 10: 5 from USDaf, 5 pending loss; the queued 3 is
    // not used.
    let (c, total) = run_no_netting(&mut ph, [100, 5], [100, -5], 190);
    assert_eq!((c, total), ([100, -5], 190));
    assert_eq!(ph.taker.slots[0], slot);
    assert_eq!(ph.taker.pending_gain().unwrap(), (3 * S) as u128);
    assert_eq!(ph.ledger.pending_gain_total, gains);
    assert_eq!(
        (ph.ledger.pending_loss_total, ph.taker.recorded_loss),
        ((5 * S) as u128, (5 * S) as u128)
    );
    assert_eq!(ph.report.paid, [0, 0]);
    // Conservation: positive cash claims (aggregate plus uncovered loss)
    // are what the kernel left, 190 of aggregate with the taker at -5.
    assert_eq!(total * S + ph.ledger.pending_loss_total as i128, 195 * S);
}

#[test]
fn a_loss_beyond_cash_nets_the_traders_own_older_gain_then_stays_pending() {
    // With the netting switch on.
    let mut ph = queued_behind_another_head();
    // Taker had 5 and loses 10: 5 from USDaf, 3 netted, 2 pending loss.
    let (c, _) = run_netting(&mut ph, [100, 5], [100, -5], 190);
    assert_eq!(c[1], -2);
    assert_eq!(ph.taker.pending_gain().unwrap(), 0);
    assert_eq!(
        ph.taker.slot_count, 1,
        "the netted ticket stays queued at zero"
    );
    assert_eq!(
        (ph.ledger.pending_loss_total, ph.taker.recorded_loss),
        ((2 * S) as u128, (2 * S) as u128)
    );
}

#[test]
fn both_winners_are_paid_in_ticket_order_from_what_is_free() {
    // Both sides gain 5 (they opened at different prices); 6 is unclaimed.
    // The maker's ticket is first and is paid in full; the taker gets the rest.
    let mut ph = state(206);
    let (c, _) = run(&mut ph, [100, 100], [105, 105], 210);
    assert_eq!(c, [105, 101]);
    assert_eq!(ph.report.paid, [(5 * S) as u128, S as u128]);
    assert_eq!(ph.maker.head_amount(&ph.ledger), None);
    assert_eq!(ph.taker.head_amount(&ph.ledger), Some((4 * S) as u128));
    assert_eq!(
        (ph.ledger.head_ticket, ph.ledger.pending_gain_total),
        (2, (4 * S) as u128)
    );
}

#[test]
fn the_head_is_paid_while_a_later_ticket_waits() {
    // An earlier fill left the maker at the head (10) and a third trader behind
    // it (20). Only 10 is free: the head is paid in full and the later ticket,
    // which is not this fill's, stays queued.
    let mut ph = state(210);
    ph.maker
        .enqueue(&mut ph.ledger, (10 * S) as u128, 0)
        .unwrap();
    let mut later = settlement();
    later.enqueue(&mut ph.ledger, (20 * S) as u128, 0).unwrap();
    let (c, total) = run(&mut ph, [100, 100], [100, 100], 200);
    assert_eq!((c, total), ([110, 100], 210));
    assert_eq!(ph.report.paid, [(10 * S) as u128, 0]);
    assert_eq!(
        (ph.ledger.head_ticket, ph.ledger.pending_gain_total),
        (2, (20 * S) as u128)
    );
    assert_eq!(later.head_amount(&ph.ledger), Some((20 * S) as u128));
}

#[test]
fn a_later_ticket_is_not_paid_before_the_head() {
    // A third trader holds the head (10); the taker holds the next ticket (5).
    // Plenty is free, but the taker is not the head and is not paid.
    let mut ph = state(300);
    let mut head = settlement();
    head.enqueue(&mut ph.ledger, (10 * S) as u128, 0).unwrap();
    ph.taker
        .enqueue(&mut ph.ledger, (5 * S) as u128, 0)
        .unwrap();
    let (c, _) = run(&mut ph, [100, 100], [100, 100], 200);
    assert_eq!(c, [100, 100]);
    assert_eq!(ph.report.paid, [0, 0]);
    assert_eq!(
        (ph.ledger.head_ticket, ph.ledger.pending_gain_total),
        (1, (15 * S) as u128)
    );
}

#[test]
fn an_isolated_gain_leaves_the_cross_loss_pending_and_is_paid_to_its_compartment() {
    // With the netting switch off.
    // Before the fill: isolated 20, cross -2, taker 100; 120 in custody.
    let mut ph = state(120);
    let mut iso = cash(30);
    let mut cross = cash(-2);
    let mut t = cash(90);
    let mut totals = FundingTotals {
        cash_numerator: 118 * S,
        remainder: 0,
    };
    ph.maker
        .reconcile_loss(&mut ph.ledger, (2 * S) as u128)
        .unwrap();
    {
        let mut ms = SideCash {
            before: cash(20),
            selected: &mut iso,
            cross: Some(&mut cross),
        };
        let mut ts = SideCash {
            before: cash(100),
            selected: &mut t,
            cross: None,
        };
        record_with(&mut ph, [&mut ms, &mut ts], &mut totals, false).unwrap();
        pay(&mut ph, [&mut ms, &mut ts], &mut totals).unwrap();
    }
    // The isolated gain of 10 leaves the compartment for the queue (ticket
    // 1, the head) and is paid back in full from free USDaf (120 - (108 + 2)
    // = 10); it does not clear the cross loss of 2, which stays pending.
    assert_eq!((iso.cash_numerator, cross.cash_numerator), (30 * S, -2 * S));
    assert_eq!(
        (ph.ledger.pending_loss_total, totals.cash_numerator),
        ((2 * S) as u128, 118 * S)
    );
    assert_eq!(ph.report.paid, [(10 * S) as u128, 0]);
    assert_eq!((ph.maker.slot_count, ph.ledger.pending_gain_total), (0, 0));
}

#[test]
fn isolated_gain_nets_the_cross_loss_and_is_paid_to_its_compartment() {
    // With the netting switch on.
    // Before the fill: isolated 20, cross -2, taker 100; 120 in custody.
    let mut ph = state(120);
    let mut iso = cash(30);
    let mut cross = cash(-2);
    let mut t = cash(90);
    let mut totals = FundingTotals {
        cash_numerator: 118 * S,
        remainder: 0,
    };
    ph.maker
        .reconcile_loss(&mut ph.ledger, (2 * S) as u128)
        .unwrap();
    {
        let mut ms = SideCash {
            before: cash(20),
            selected: &mut iso,
            cross: Some(&mut cross),
        };
        let mut ts = SideCash {
            before: cash(100),
            selected: &mut t,
            cross: None,
        };
        record_with(&mut ph, [&mut ms, &mut ts], &mut totals, true).unwrap();
        pay(&mut ph, [&mut ms, &mut ts], &mut totals).unwrap();
    }
    // The isolated gain of 10 leaves the compartment, first clears the cross
    // loss of 2, and the remaining 8 is paid back into the compartment.
    assert_eq!((iso.cash_numerator, cross.cash_numerator), (28 * S, 0));
    assert_eq!(
        (ph.ledger.pending_loss_total, totals.cash_numerator),
        (0, 118 * S)
    );
}

#[test]
fn maintenance_credit_applies_only_without_a_risk_increase() {
    let c = FundingCashState {
        cash_numerator: 5 * S,
        remainder: 7,
    };
    assert_eq!(
        maintenance_credit(c, (3 * S) as u128, false).unwrap(),
        FundingCashState {
            cash_numerator: 8 * S,
            remainder: 7
        }
    );
    assert_eq!(maintenance_credit(c, (3 * S) as u128, true).unwrap(), c);
    assert_eq!(maintenance_credit(c, 0, false).unwrap(), c);
    assert!(maintenance_credit(
        FundingCashState {
            cash_numerator: i128::MAX,
            remainder: 0
        },
        1,
        false
    )
    .is_err());
}

#[test]
fn an_isolated_gain_first_clears_its_own_compartment_debt() {
    // The compartment owed $3 in cash plus one carry unit; its leg gains $10.
    // The debt rounds up to 3*S + 1 cash units, which are netted first, so
    // the compartment ends at exactly +1 unit (carry -1) and only the rest is
    // queued.
    let mut ph = state(120);
    let before = FundingCashState {
        cash_numerator: -3 * S,
        remainder: -1,
    };
    let mut iso = FundingCashState {
        cash_numerator: 7 * S,
        remainder: -1,
    };
    let mut cross = cash(0);
    let mut t = cash(90);
    let mut totals = FundingTotals {
        cash_numerator: 114 * S,
        remainder: -1,
    };
    {
        let mut ms = SideCash {
            before,
            selected: &mut iso,
            cross: Some(&mut cross),
        };
        let mut ts = SideCash {
            before: cash(100),
            selected: &mut t,
            cross: None,
        };
        record(&mut ph, [&mut ms, &mut ts], &mut totals).unwrap();
    }
    assert_eq!((iso.cash_numerator, iso.remainder), (1, -1));
    assert_eq!(ph.maker.pending_gain().unwrap(), (7 * S - 1) as u128);
    assert_eq!(cross.cash_numerator, 0);
    assert_eq!(totals.cash_numerator, 107 * S + 1);
}

#[test]
fn an_older_ticket_is_paid_into_cross_cash_not_the_new_compartment() {
    // The maker's ticket 1 (10) came from an earlier fill. This fill opens an
    // isolated leg with no realised result; 10 is free, so the old gain is paid,
    // into cross cash: it does not belong to the new compartment.
    let mut ph = state(220);
    ph.maker
        .enqueue(&mut ph.ledger, (10 * S) as u128, 0)
        .unwrap();
    ph.first_ticket = ph.ledger.next_ticket;
    let mut iso = cash(20);
    let mut cross = cash(80);
    let mut t = cash(100);
    let mut totals = FundingTotals {
        cash_numerator: 200 * S,
        remainder: 0,
    };
    {
        let mut ms = SideCash {
            before: cash(20),
            selected: &mut iso,
            cross: Some(&mut cross),
        };
        let mut ts = SideCash {
            before: cash(100),
            selected: &mut t,
            cross: None,
        };
        record(&mut ph, [&mut ms, &mut ts], &mut totals).unwrap();
        pay(&mut ph, [&mut ms, &mut ts], &mut totals).unwrap();
    }
    assert_eq!((iso.cash_numerator, cross.cash_numerator), (20 * S, 90 * S));
    assert_eq!(ph.report.paid, [(10 * S) as u128, 0]);
    assert_eq!(
        (ph.ledger.head_ticket, ph.ledger.pending_gain_total),
        (2, 0)
    );
}

#[test]
fn a_negative_compartment_is_an_uncovered_loss_and_frees_nothing() {
    // The maker's isolated leg loses 30 from a compartment holding 20, leaving
    // it at -10; another compartment of the same trader (outside this fill)
    // owes 3. The taker's gain of 30 is queued. Aggregate cash is 200, but the
    // 13 owed by compartments hides 13 of positive claims, so with 213 in
    // custody nothing is free and nothing is paid.
    let mut ph = state(213);
    ph.other_loss = [(3 * S) as u128, 0];
    let mut iso = cash(-10);
    let mut cross = cash(80);
    let mut t = cash(130);
    let mut totals = FundingTotals {
        cash_numerator: 230 * S,
        remainder: 0,
    };
    {
        let mut ms = SideCash {
            before: cash(20),
            selected: &mut iso,
            cross: Some(&mut cross),
        };
        let mut ts = SideCash {
            before: cash(100),
            selected: &mut t,
            cross: None,
        };
        record(&mut ph, [&mut ms, &mut ts], &mut totals).unwrap();
        pay(&mut ph, [&mut ms, &mut ts], &mut totals).unwrap();
    }
    assert_eq!(ph.maker.recorded_loss, (13 * S) as u128);
    assert_eq!(ph.ledger.pending_loss_total, (13 * S) as u128);
    assert_eq!(ph.report.paid, [0, 0]);
    assert_eq!(ph.taker.pending_gain().unwrap(), (30 * S) as u128);
    // One more unit of custody frees exactly one unit for the head.
    let free =
        free_shares_at_par(214, 0, totals.cash_numerator, totals.remainder, &ph.ledger).unwrap();
    assert_eq!(free, S as u128);
}

/// The settlement phases pay the queue head only from free USDaf, and an
/// open copy-slice residual on the ledger is not free: the unit of custody
/// that would have paid the head is held for the slice instead.
#[test]
fn an_open_slice_residual_is_never_paid_to_the_queue_head() {
    let run = |residual: u128| {
        let mut ph = state(214);
        ph.ledger.open_residual = residual;
        ph.other_loss = [(3 * S) as u128, 0];
        let mut iso = cash(-10);
        let mut cross = cash(80);
        let mut t = cash(130);
        let mut totals = FundingTotals {
            cash_numerator: 230 * S,
            remainder: 0,
        };
        {
            let mut ms = SideCash {
                before: cash(20),
                selected: &mut iso,
                cross: Some(&mut cross),
            };
            let mut ts = SideCash {
                before: cash(100),
                selected: &mut t,
                cross: None,
            };
            record(&mut ph, [&mut ms, &mut ts], &mut totals).unwrap();
            pay(&mut ph, [&mut ms, &mut ts], &mut totals).unwrap();
        }
        (ph.report.paid, ph.ledger.open_residual)
    };
    let (paid, _) = run(0);
    assert_eq!(paid, [0, S as u128], "one free unit pays the head");
    let (paid, left) = run(S as u128);
    assert_eq!(paid, [0, 0], "the residual holds that unit");
    assert_eq!(left, S as u128, "the phases never move the residual");
    let (paid, _) = run(S as u128 - 1);
    assert_eq!(paid, [0, 1], "only what is above the residual is free");
}

#[test]
fn a_gain_leaves_a_cross_debt_with_carry_pending_and_is_paid_whole() {
    // With the netting switch off.
    // The maker owes 4 units and one carry unit (exact -4.000001); it gains 10
    // and the taker loses 10. The whole 10 is queued (the debt, rounded up,
    // stays recorded) and paid in full from free USDaf, landing on the same
    // cash netting would leave.
    let mut ph = state(200);
    ph.maker
        .reconcile_loss(&mut ph.ledger, (5 * S) as u128)
        .unwrap();
    let mut m = FundingCashState {
        cash_numerator: 6 * S,
        remainder: -1,
    };
    let mut t = cash(90);
    let mut totals = FundingTotals {
        cash_numerator: 96 * S,
        remainder: -1,
    };
    {
        let mut ms = SideCash {
            before: FundingCashState {
                cash_numerator: -4 * S,
                remainder: -1,
            },
            selected: &mut m,
            cross: None,
        };
        let mut ts = SideCash {
            before: cash(100),
            selected: &mut t,
            cross: None,
        };
        record_with(&mut ph, [&mut ms, &mut ts], &mut totals, false).unwrap();
        assert_eq!(
            (ms.selected.cash_numerator, ms.selected.remainder),
            (-4 * S, -1)
        );
        assert_eq!(ph.maker.recorded_loss, (4 * S + 1) as u128);
        pay(&mut ph, [&mut ms, &mut ts], &mut totals).unwrap();
    }
    assert_eq!(ph.report.paid, [(10 * S) as u128, 0]);
    assert_eq!(ph.ledger.pending_gain_total, 0);
    assert_eq!(totals.cash_numerator, 96 * S);
    assert_eq!((m.cash_numerator, m.remainder), (6 * S, -1));
}

#[test]
fn a_gain_clears_the_whole_cross_debt_carry_included() {
    // With the netting switch on.
    // The maker owes 4 units and one carry unit (exact -4.000001); it gains 10
    // and the taker loses 10. Five whole units clear the debt, so no fraction
    // is left owed and nothing is recorded as a loss; the rest is paid.
    let mut ph = state(200);
    ph.maker
        .reconcile_loss(&mut ph.ledger, (5 * S) as u128)
        .unwrap();
    let mut m = FundingCashState {
        cash_numerator: 6 * S,
        remainder: -1,
    };
    let mut t = cash(90);
    let mut totals = FundingTotals {
        cash_numerator: 96 * S,
        remainder: -1,
    };
    {
        let mut ms = SideCash {
            before: FundingCashState {
                cash_numerator: -4 * S,
                remainder: -1,
            },
            selected: &mut m,
            cross: None,
        };
        let mut ts = SideCash {
            before: cash(100),
            selected: &mut t,
            cross: None,
        };
        record_with(&mut ph, [&mut ms, &mut ts], &mut totals, true).unwrap();
        assert_eq!(
            (ms.selected.cash_numerator, ms.selected.remainder),
            (-4 * S + 4 * S + 1, -1)
        );
        pay(&mut ph, [&mut ms, &mut ts], &mut totals).unwrap();
    }
    assert_eq!(
        (ph.maker.recorded_loss, ph.ledger.pending_loss_total),
        (0, 0)
    );
    assert_eq!(ph.report.paid, [(10 * S - 4 * S - 1) as u128, 0]);
    assert_eq!((m.cash_numerator, m.remainder), (6 * S, -1));
}

#[test]
fn a_ticket_this_fill_issued_is_paid_into_the_settled_compartment() {
    // The maker's isolated leg gains 10 in a fill where the taker pays 10: the
    // gain takes a ticket this fill issued and is paid back into the
    // compartment, not cross cash. An older ticket of another trader would
    // have been paid first; there is none.
    let mut ph = state(200);
    ph.first_ticket = ph.ledger.next_ticket;
    let mut iso = cash(30);
    let mut cross = cash(80);
    let mut t = cash(90);
    let mut totals = FundingTotals {
        cash_numerator: 200 * S,
        remainder: 0,
    };
    {
        let mut ms = SideCash {
            before: cash(20),
            selected: &mut iso,
            cross: Some(&mut cross),
        };
        let mut ts = SideCash {
            before: cash(100),
            selected: &mut t,
            cross: None,
        };
        record(&mut ph, [&mut ms, &mut ts], &mut totals).unwrap();
        pay(&mut ph, [&mut ms, &mut ts], &mut totals).unwrap();
    }
    assert_eq!((iso.cash_numerator, cross.cash_numerator), (30 * S, 80 * S));
    assert_eq!(
        (ph.report.paid, ph.ledger.head_ticket, ph.ledger.next_ticket),
        ([(10 * S) as u128, 0], 2, 2)
    );
}

/// The ordinary rates of a market charging `taker_bps` and `maker_bps`
/// (1 bp = 100 ppm).
fn market(taker_bps: u16, maker_bps: i16) -> FeeSchedule {
    FeeSchedule {
        taker_ppm: taker_bps * 100,
        maker_ppm: maker_bps * 100,
        designated: false,
    }
}

/// Size and price whose notional makes one basis point of fee one atom.
const SIZE: u64 = 10_000_000;
const PRICE: u64 = 1_000;

fn health<T: std::fmt::Debug>(r: Result<T>) {
    let e = format!("{:?}", r.expect_err("must refuse"));
    assert!(e.contains("Health"), "{e}");
}

/// The taker closes a winning position: before the fill it held `cash`
/// atoms and realises 10, which is queued because nothing is free.
fn winning_close(cash_atoms: i128) -> (PhaseState, FundingCashState, FundingCashState, i128) {
    let mut ph = state((100 + cash_atoms) as u64);
    let (c, total) = run(
        &mut ph,
        [100, cash_atoms],
        [100, cash_atoms + 10],
        110 + cash_atoms,
    );
    assert_eq!(
        (c[1], ph.taker.pending_gain().unwrap()),
        (cash_atoms, (10 * S) as u128)
    );
    (ph, cash(c[0]), cash(c[1]), total * S)
}

#[test]
fn a_winning_close_without_cash_leaves_its_fee_inside_the_queued_entry() {
    let (mut ph, mut m, mut t, mut agg) = winning_close(0);
    let gain_total = ph.ledger.pending_gain_total;
    let next = stage_fees(
        &mut ph,
        &market(4, 0),
        SIZE,
        [PRICE, PRICE],
        FeeRole::Maker,
        &mut m,
        &mut t,
        None,
        None,
        &mut agg,
        100,
        [false, false],
    )
    .unwrap();
    // Nothing is booked or debited; the entry's total stays the realised gain.
    assert_eq!((next, t.cash_numerator, agg), (0, 0, 100 * S));
    assert_eq!(
        ph.taker.slots[0],
        PendingGainSlot {
            ticket: 1,
            amount: (6 * S) as u128,
            fee: (4 * S) as u128
        }
    );
    assert_eq!(
        (ph.ledger.pending_gain_total, ph.report.gain[1]),
        (gain_total, (6 * S) as u128)
    );
    // Free USDaf is unchanged until the entry is paid.
    assert_eq!(
        free_shares_at_par(100, next, agg, 0, &ph.ledger).unwrap(),
        0
    );
}

#[test]
fn a_winning_close_pays_what_cash_allows_and_defers_the_rest() {
    let (mut ph, mut m, mut t, mut agg) = winning_close(1);
    let next = stage_fees(
        &mut ph,
        &market(4, 0),
        SIZE,
        [PRICE, PRICE],
        FeeRole::Maker,
        &mut m,
        &mut t,
        None,
        None,
        &mut agg,
        101,
        [false, false],
    )
    .unwrap();
    assert_eq!((next, t.cash_numerator, agg), (1, 0, 100 * S));
    assert_eq!(
        ph.taker.slots[0],
        PendingGainSlot {
            ticket: 1,
            amount: (7 * S) as u128,
            fee: (3 * S) as u128
        }
    );
}

#[test]
fn a_fee_is_not_deferred_for_new_risk_or_beyond_the_queued_gain() {
    // Opening or increasing risk must pay its fee from cash.
    let (mut ph, mut m, mut t, mut agg) = winning_close(0);
    let before = (ph.taker.clone(), ph.ledger.clone());
    health(stage_fees(
        &mut ph,
        &market(4, 0),
        SIZE,
        [PRICE, PRICE],
        FeeRole::Maker,
        &mut m,
        &mut t,
        None,
        None,
        &mut agg,
        100,
        [false, true],
    ));
    assert_eq!((ph.taker.clone(), ph.ledger.clone()), before);
    // A fee above the only queued entry's trader part is refused.
    health(stage_fees(
        &mut ph,
        &market(11, 0),
        SIZE,
        [PRICE, PRICE],
        FeeRole::Maker,
        &mut m,
        &mut t,
        None,
        None,
        &mut agg,
        100,
        [false, false],
    ));
    assert_eq!((ph.taker.clone(), ph.ledger.clone()), before);
}

#[test]
fn with_a_maker_rebate_only_the_net_taker_fee_can_wait() {
    // Taker 10 bps, maker rebate 2 bps: the rebate must be backed by fee the
    // taker pays in cash, so with no cash the close is refused.
    let (mut ph, mut m, mut t, mut agg) = winning_close(0);
    health(stage_fees(
        &mut ph,
        &market(10, -2),
        SIZE,
        [PRICE, PRICE],
        FeeRole::Maker,
        &mut m,
        &mut t,
        None,
        None,
        &mut agg,
        100,
        [false, false],
    ));
    // With 2 atoms the taker pays the rebate and 8 wait in the entry.
    let (mut ph, mut m, mut t, mut agg) = winning_close(2);
    let next = stage_fees(
        &mut ph,
        &market(10, -2),
        SIZE,
        [PRICE, PRICE],
        FeeRole::Maker,
        &mut m,
        &mut t,
        None,
        None,
        &mut agg,
        102,
        [false, false],
    )
    .unwrap();
    assert_eq!(
        (next, t.cash_numerator, m.cash_numerator, agg),
        (0, 0, 102 * S, 102 * S)
    );
    assert_eq!(
        ph.taker.slots[0],
        PendingGainSlot {
            ticket: 1,
            amount: (2 * S) as u128,
            fee: (8 * S) as u128
        }
    );
}

#[test]
fn phase_three_pays_an_entrys_fee_part_to_the_reserve_first() {
    for (custody, fee_paid, trader_paid) in [(207u64, 2u64, 5i128), (203, 2, 1), (201, 1, 0)] {
        let mut ph = state(custody);
        ph.maker
            .enqueue(&mut ph.ledger, (7 * S) as u128, 1)
            .unwrap();
        ph.maker
            .defer_fee(crate::state::FeePlace::Slot(0), (2 * S) as u128)
            .unwrap();
        ph.first_ticket = ph.ledger.next_ticket;
        let (c, total) = run(&mut ph, [100, 100], [100, 100], 200);
        assert_eq!(
            (ph.fees, c[0], total),
            (fee_paid, 100 + trader_paid, 200 + trader_paid)
        );
        assert_eq!(ph.report.paid[0], (trader_paid * S) as u128);
        assert_eq!(
            ph.ledger.pending_gain_total,
            ((7 - fee_paid as i128 - trader_paid) * S) as u128
        );
    }
}

#[test]
fn a_winning_maker_defers_its_own_fee_on_a_market_without_rebate() {
    // The maker closes a winning position with no cash; 10 is queued.
    let mut ph = state(100);
    let (c, total) = run(&mut ph, [0, 100], [10, 100], 110);
    assert_eq!(
        (c[0], ph.maker.pending_gain().unwrap()),
        (0, (10 * S) as u128)
    );
    let (mut m, mut t, mut agg) = (cash(c[0]), cash(c[1]), total * S);
    // Taker 1 bp (paid from its cash), maker 3 bps (deferred).
    let next = stage_fees(
        &mut ph,
        &market(1, 3),
        SIZE,
        [PRICE, PRICE],
        FeeRole::Maker,
        &mut m,
        &mut t,
        None,
        None,
        &mut agg,
        100,
        [false, false],
    )
    .unwrap();
    assert_eq!(
        (next, m.cash_numerator, t.cash_numerator, agg),
        (1, 0, 99 * S, 99 * S)
    );
    assert_eq!(
        ph.maker.slots[0],
        PendingGainSlot {
            ticket: 1,
            amount: (7 * S) as u128,
            fee: (3 * S) as u128
        }
    );
    assert_eq!(ph.taker.pending_total().unwrap(), 0);
    assert_eq!(
        (ph.ledger.pending_gain_total, ph.report.gain),
        ((10 * S) as u128, [(7 * S) as u128, 0])
    );
}

#[test]
fn a_requeued_overflow_pays_only_this_fills_gain_into_the_compartment() {
    // The maker holds tickets 1..=8 (one unit each) and an older overflow of 3.
    // This fill's isolated leg gains 10, which joins the overflow. Phase 3 pays
    // every ticket; the first payment frees a slot, so the overflow (3 + 10)
    // takes ticket 9 in this fill. Of it, only the 10 realised here is paid into
    // the compartment; the older 3 and tickets 1..=8 go to cross cash.
    let mut ph = state(211);
    for k in 0..MAX_PENDING_GAIN_SLOTS {
        ph.maker.slots[k] = PendingGainSlot {
            ticket: 1 + k as u64,
            amount: S as u128,
            fee: 0,
        };
    }
    ph.maker.slot_count = MAX_PENDING_GAIN_SLOTS as u8;
    ph.maker.overflow = (3 * S) as u128;
    ph.ledger.pending_gain_total = (11 * S) as u128;
    ph.ledger.next_ticket = 9;
    ph.first_ticket = 9;
    let mut iso = cash(30);
    let mut cross = cash(80);
    let mut t = cash(90);
    let mut totals = FundingTotals {
        cash_numerator: 200 * S,
        remainder: 0,
    };
    {
        let mut ms = SideCash {
            before: cash(20),
            selected: &mut iso,
            cross: Some(&mut cross),
        };
        let mut ts = SideCash {
            before: cash(100),
            selected: &mut t,
            cross: None,
        };
        record(&mut ph, [&mut ms, &mut ts], &mut totals).unwrap();
        assert_eq!(
            (ph.maker.overflow, ph.fresh[0]),
            ((13 * S) as u128, (10 * S) as u128)
        );
        pay(&mut ph, [&mut ms, &mut ts], &mut totals).unwrap();
    }
    assert_eq!(
        (iso.cash_numerator, cross.cash_numerator, t.cash_numerator),
        (30 * S, 91 * S, 90 * S)
    );
    assert_eq!(totals.cash_numerator, 211 * S);
    assert_eq!((ph.report.paid[0], ph.fresh[0]), ((21 * S) as u128, 0));
    assert_eq!(
        (
            ph.maker.slot_count,
            ph.maker.overflow,
            ph.ledger.pending_gain_total
        ),
        (0, 0, 0)
    );
    assert_eq!((ph.ledger.head_ticket, ph.ledger.next_ticket), (10, 10));
}

/// The taker holds older queued entries of `amounts` trader units (tickets
/// 1, 2, ...), none from this fill, and nothing is free for the head.
fn older_entries(amounts: &[i128]) -> PhaseState {
    let mut ph = state(100);
    for (k, a) in amounts.iter().enumerate() {
        ph.taker.slots[k] = PendingGainSlot {
            ticket: 1 + k as u64,
            amount: (a * S) as u128,
            fee: 0,
        };
    }
    ph.taker.slot_count = amounts.len() as u8;
    ph.ledger.next_ticket = 1 + amounts.len() as u64;
    ph.ledger.pending_gain_total = (amounts.iter().sum::<i128>() * S) as u128;
    ph.first_ticket = ph.ledger.next_ticket;
    ph
}

#[test]
fn a_losing_reduce_without_cash_leaves_its_fee_in_the_newest_older_entry() {
    // The taker's loss left it no cash; it holds tickets 1 (3) and 2 (10).
    let mut ph = older_entries(&[3, 10]);
    let (mut m, mut t, mut agg) = (cash(100), cash(0), 100 * S);
    let next = stage_fees(
        &mut ph,
        &market(4, 0),
        SIZE,
        [PRICE, PRICE],
        FeeRole::Maker,
        &mut m,
        &mut t,
        None,
        None,
        &mut agg,
        100,
        [false, false],
    )
    .unwrap();
    // Nothing is booked or debited; the fee waits in ticket 2, the newest.
    assert_eq!(
        (next, t.cash_numerator, m.cash_numerator, agg),
        (0, 0, 100 * S, 100 * S)
    );
    assert_eq!(
        ph.taker.slots[0],
        PendingGainSlot {
            ticket: 1,
            amount: (3 * S) as u128,
            fee: 0
        }
    );
    assert_eq!(
        ph.taker.slots[1],
        PendingGainSlot {
            ticket: 2,
            amount: (6 * S) as u128,
            fee: (4 * S) as u128
        }
    );
    assert_eq!(
        (ph.ledger.pending_gain_total, ph.report.gain[1], ph.fresh[1]),
        ((13 * S) as u128, (9 * S) as u128, 0)
    );
    assert_eq!(
        free_shares_at_par(100, next, agg, 0, &ph.ledger).unwrap(),
        0
    );
    // Later 13 USDaf are free: ticket 1 is paid, then ticket 2's fee part
    // into the reserve before its trader part.
    ph.deposited = 113;
    ph.fees = next;
    let (c, total) = run(&mut ph, [100, 0], [100, 0], 100);
    assert_eq!((ph.fees, c[1], total), (4, 9, 109));
    assert_eq!(ph.report.paid[1], (9 * S) as u128);
    assert_eq!(
        (
            ph.taker.slot_count,
            ph.ledger.pending_gain_total,
            ph.ledger.head_ticket
        ),
        (0, 0, 3)
    );
}

#[test]
fn a_winning_close_owing_a_loss_queues_its_gain_and_its_fee_waits_there() {
    // With the netting switch off.
    // The taker owed 5 and realises 5: the gain does not clear its own debt;
    // it is queued at ticket 2 (nothing is free for the head), the loss
    // stays, and the fee of 4 waits in this fill's entry.
    let mut ph = older_entries(&[10]);
    let (c, total) = run_no_netting(&mut ph, [100, -5], [100, 0], 100);
    assert_eq!(
        (c, total, ph.fresh[1], ph.taker.slot_count),
        ([100, -5], 95, (5 * S) as u128, 2)
    );
    assert_eq!(ph.taker.recorded_loss, (5 * S) as u128);
    let (mut m, mut t, mut agg) = (cash(c[0]), cash(c[1]), total * S);
    let next = stage_fees(
        &mut ph,
        &market(4, 0),
        SIZE,
        [PRICE, PRICE],
        FeeRole::Maker,
        &mut m,
        &mut t,
        None,
        None,
        &mut agg,
        100,
        [false, false],
    )
    .unwrap();
    assert_eq!((next, t.cash_numerator, agg), (0, -5 * S, 95 * S));
    assert_eq!(
        ph.taker.slots[..2],
        [
            PendingGainSlot {
                ticket: 1,
                amount: (10 * S) as u128,
                fee: 0
            },
            PendingGainSlot {
                ticket: 2,
                amount: S as u128,
                fee: (4 * S) as u128
            }
        ]
    );
    assert_eq!(
        (ph.ledger.pending_gain_total, ph.report.gain[1]),
        ((15 * S) as u128, (11 * S) as u128)
    );
}

#[test]
fn a_winning_close_netted_to_zero_leaves_its_fee_in_an_older_entry() {
    // With the netting switch on. The taker owed 5 and realises 5: the whole
    // gain clears its own debt, so nothing is queued in this fill and the
    // fee waits in its older ticket 1.
    let mut ph = older_entries(&[10]);
    let (c, total) = run_netting(&mut ph, [100, -5], [100, 0], 100);
    assert_eq!(
        (c, total, ph.fresh[1], ph.taker.slot_count),
        ([100, 0], 100, 0, 1)
    );
    let (mut m, mut t, mut agg) = (cash(c[0]), cash(c[1]), total * S);
    let next = stage_fees(
        &mut ph,
        &market(4, 0),
        SIZE,
        [PRICE, PRICE],
        FeeRole::Maker,
        &mut m,
        &mut t,
        None,
        None,
        &mut agg,
        100,
        [false, false],
    )
    .unwrap();
    assert_eq!((next, t.cash_numerator, agg), (0, 0, 100 * S));
    assert_eq!(
        ph.taker.slots[0],
        PendingGainSlot {
            ticket: 1,
            amount: (6 * S) as u128,
            fee: (4 * S) as u128
        }
    );
    assert_eq!(
        (ph.ledger.pending_gain_total, ph.report.gain[1], ph.fresh[1]),
        ((10 * S) as u128, (6 * S) as u128, 0)
    );
}

/// A fee the trader cannot place is refused with no change to its queue.
fn refused_unchanged(ph: &mut PhaseState, cash_atoms: i128, increase: [bool; 2]) {
    let before = (ph.taker.clone(), ph.ledger.clone(), ph.fresh);
    let (mut m, mut t, mut agg) = (cash(100), cash(cash_atoms), (100 + cash_atoms) * S);
    health(stage_fees(
        ph,
        &market(4, 0),
        SIZE,
        [PRICE, PRICE],
        FeeRole::Maker,
        &mut m,
        &mut t,
        None,
        None,
        &mut agg,
        100,
        increase,
    ));
    assert_eq!((ph.taker.clone(), ph.ledger.clone(), ph.fresh), before);
}

#[test]
fn a_winning_close_owing_a_loss_without_an_older_entry_holds_its_fee_in_its_own_gain() {
    // With the netting switch off.
    // Without netting the close's gain of 5 is queued (ticket 1, unpaid: no
    // USDaf is free), so the fee of 4 can wait there and the fee staging
    // passes. (In a fill the later margin check then refuses this trader:
    // cash -5 plus the remaining gain 1 is below zero; see the integration
    // test `a_winning_close_owing_a_loss_without_an_entry_is_refused`.)
    let mut ph = state(100);
    let (c, total) = run_no_netting(&mut ph, [100, -5], [100, 0], 100);
    assert_eq!((c, total, ph.taker.slot_count), ([100, -5], 95, 1));
    let (mut m, mut t, mut agg) = (cash(c[0]), cash(c[1]), total * S);
    let next = stage_fees(
        &mut ph,
        &market(4, 0),
        SIZE,
        [PRICE, PRICE],
        FeeRole::Maker,
        &mut m,
        &mut t,
        None,
        None,
        &mut agg,
        100,
        [false, false],
    )
    .unwrap();
    assert_eq!((next, t.cash_numerator, agg), (0, -5 * S, 95 * S));
    assert_eq!(
        ph.taker.slots[0],
        PendingGainSlot {
            ticket: 1,
            amount: S as u128,
            fee: (4 * S) as u128
        }
    );
    assert_eq!(ph.ledger.pending_gain_total, (5 * S) as u128);
}

#[test]
fn a_winning_close_netted_to_zero_without_a_queued_entry_is_refused() {
    // With the netting switch on.
    let mut ph = state(100);
    let (c, total) = run_netting(&mut ph, [100, -5], [100, 0], 100);
    assert_eq!((c, total, ph.taker.slot_count), ([100, 0], 100, 0));
    refused_unchanged(&mut ph, 0, [false, false]);
}

#[test]
fn a_newest_entry_too_small_passes_the_fee_to_an_older_one() {
    // Ticket 2 (3 units) cannot hold 4; ticket 1 can, so the fee waits there
    // whole. Tickets and order are unchanged.
    let mut ph = older_entries(&[10, 3]);
    let (mut m, mut t, mut agg) = (cash(100), cash(0), 100 * S);
    let next = stage_fees(
        &mut ph,
        &market(4, 0),
        SIZE,
        [PRICE, PRICE],
        FeeRole::Maker,
        &mut m,
        &mut t,
        None,
        None,
        &mut agg,
        100,
        [false, false],
    )
    .unwrap();
    assert_eq!((next, t.cash_numerator, agg), (0, 0, 100 * S));
    assert_eq!(
        ph.taker.slots[0],
        PendingGainSlot {
            ticket: 1,
            amount: (6 * S) as u128,
            fee: (4 * S) as u128
        }
    );
    assert_eq!(
        ph.taker.slots[1],
        PendingGainSlot {
            ticket: 2,
            amount: (3 * S) as u128,
            fee: 0
        }
    );
    assert_eq!(
        (ph.ledger.pending_gain_total, ph.report.gain[1]),
        ((13 * S) as u128, (9 * S) as u128)
    );
}

#[test]
fn without_netting_a_loss_keeps_the_newest_entry_and_the_fee_waits_in_an_older_one() {
    // With the netting switch off.
    // The taker loses 3 with no cash: the loss stays pending and both
    // entries keep their amounts; the fee (4) does not fit ticket 2 (3), so
    // it waits in ticket 1.
    let mut ph = older_entries(&[10, 3]);
    let (c, total) = run_no_netting(&mut ph, [100, 0], [100, -3], 97);
    assert_eq!((c, total), ([100, -3], 97));
    assert_eq!(
        (ph.ledger.pending_loss_total, ph.taker.recorded_loss),
        ((3 * S) as u128, (3 * S) as u128)
    );
    let (mut m, mut t, mut agg) = (cash(c[0]), cash(c[1]), total * S);
    let next = stage_fees(
        &mut ph,
        &market(4, 0),
        SIZE,
        [PRICE, PRICE],
        FeeRole::Maker,
        &mut m,
        &mut t,
        None,
        None,
        &mut agg,
        100,
        [false, false],
    )
    .unwrap();
    assert_eq!((next, t.cash_numerator, agg), (0, -3 * S, 97 * S));
    assert_eq!(
        ph.taker.slots[..2],
        [
            PendingGainSlot {
                ticket: 1,
                amount: (6 * S) as u128,
                fee: (4 * S) as u128
            },
            PendingGainSlot {
                ticket: 2,
                amount: (3 * S) as u128,
                fee: 0
            }
        ]
    );
    assert_eq!(
        (ph.ledger.pending_gain_total, ph.report.gain[1]),
        ((13 * S) as u128, (9 * S) as u128)
    );
}

#[test]
fn a_newest_entry_netted_to_zero_passes_the_fee_to_an_older_one() {
    // With the netting switch on. The taker loses 3 with no cash: Phase 2
    // nets it against its newest entry (ticket 2), leaving it at zero; the
    // fee then waits in ticket 1.
    let mut ph = older_entries(&[10, 3]);
    let (c, total) = run_netting(&mut ph, [100, 0], [100, -3], 97);
    assert_eq!((c, total), ([100, 0], 100));
    assert_eq!(
        ph.taker.slots[1],
        PendingGainSlot {
            ticket: 2,
            amount: 0,
            fee: 0
        }
    );
    let (mut m, mut t, mut agg) = (cash(c[0]), cash(c[1]), total * S);
    let next = stage_fees(
        &mut ph,
        &market(4, 0),
        SIZE,
        [PRICE, PRICE],
        FeeRole::Maker,
        &mut m,
        &mut t,
        None,
        None,
        &mut agg,
        100,
        [false, false],
    )
    .unwrap();
    assert_eq!((next, t.cash_numerator, agg), (0, 0, 100 * S));
    assert_eq!(
        ph.taker.slots[0],
        PendingGainSlot {
            ticket: 1,
            amount: (6 * S) as u128,
            fee: (4 * S) as u128
        }
    );
    assert_eq!(
        ph.taker.slots[1],
        PendingGainSlot {
            ticket: 2,
            amount: 0,
            fee: 0
        }
    );
    assert_eq!(
        (ph.ledger.pending_gain_total, ph.report.gain[1]),
        ((10 * S) as u128, (6 * S) as u128)
    );
}

#[test]
fn this_fills_own_entry_too_small_passes_the_fee_to_an_older_one() {
    // This fill queues 2 in a new ticket 2; the fee of 4 does not fit there
    // but fits ticket 1. Nothing is taken from this fill's gain (`fresh`).
    let mut ph = older_entries(&[10]);
    ph.deposited = 98;
    let (c, total) = run(&mut ph, [100, 0], [98, 2], 100);
    assert_eq!((c, total, ph.fresh[1]), ([98, 0], 98, (2 * S) as u128));
    assert_eq!(
        ph.taker.slots[1],
        PendingGainSlot {
            ticket: 2,
            amount: (2 * S) as u128,
            fee: 0
        }
    );
    let (mut m, mut t, mut agg) = (cash(c[0]), cash(c[1]), total * S);
    let next = stage_fees(
        &mut ph,
        &market(4, 0),
        SIZE,
        [PRICE, PRICE],
        FeeRole::Maker,
        &mut m,
        &mut t,
        None,
        None,
        &mut agg,
        98,
        [false, false],
    )
    .unwrap();
    assert_eq!((next, t.cash_numerator, agg), (0, 0, 98 * S));
    assert_eq!(
        ph.taker.slots[0],
        PendingGainSlot {
            ticket: 1,
            amount: (6 * S) as u128,
            fee: (4 * S) as u128
        }
    );
    assert_eq!(
        ph.taker.slots[1],
        PendingGainSlot {
            ticket: 2,
            amount: (2 * S) as u128,
            fee: 0
        }
    );
    assert_eq!(
        (ph.fresh[1], ph.ledger.pending_gain_total, ph.report.gain[1]),
        ((2 * S) as u128, (12 * S) as u128, (8 * S) as u128)
    );
}

#[test]
fn a_fee_no_single_entry_can_hold_is_refused_never_split() {
    // 5 units are queued, but neither entry holds the fee of 4.
    let mut ph = older_entries(&[3, 2]);
    refused_unchanged(&mut ph, 0, [false, false]);
}

#[test]
fn an_isolated_legs_fee_waits_in_gain_from_the_traders_other_positions() {
    // The taker's isolated leg loses its compartment's last 3; the compartment
    // pays the fee and has nothing left, and cross cash does not pay it. The
    // fee waits in the taker's older entry, realised elsewhere.
    let mut ph = older_entries(&[10]);
    ph.deposited = 150;
    let mut iso = cash(0);
    let mut cross = cash(50);
    let mut m = cash(100);
    let mut totals = FundingTotals {
        cash_numerator: 150 * S,
        remainder: 0,
    };
    {
        let mut ms = SideCash {
            before: cash(100),
            selected: &mut m,
            cross: None,
        };
        let mut ts = SideCash {
            before: cash(3),
            selected: &mut iso,
            cross: Some(&mut cross),
        };
        record(&mut ph, [&mut ms, &mut ts], &mut totals).unwrap();
        pay(&mut ph, [&mut ms, &mut ts], &mut totals).unwrap();
    }
    assert_eq!(
        (ph.report.paid, ph.fresh[1], ph.ledger.pending_loss_total),
        ([0, 0], 0, 0)
    );
    let mut agg = totals.cash_numerator;
    let next = stage_fees(
        &mut ph,
        &market(4, 0),
        SIZE,
        [PRICE, PRICE],
        FeeRole::Maker,
        &mut m,
        &mut iso,
        None,
        None,
        &mut agg,
        150,
        [false, false],
    )
    .unwrap();
    assert_eq!(
        (
            next,
            iso.cash_numerator,
            cross.cash_numerator,
            m.cash_numerator,
            agg
        ),
        (0, 0, 50 * S, 100 * S, 150 * S)
    );
    assert_eq!(
        ph.taker.slots[0],
        PendingGainSlot {
            ticket: 1,
            amount: (6 * S) as u128,
            fee: (4 * S) as u128
        }
    );
    assert_eq!(ph.ledger.pending_gain_total, (10 * S) as u128);
}

#[test]
fn a_rebate_takers_net_fee_waits_in_an_older_entry() {
    // Taker 10 bps, maker rebate 2 bps. The taker's 2 atoms back the rebate;
    // the net 8 waits in its older ticket 1 (no gain this fill).
    let mut ph = older_entries(&[10]);
    let (mut m, mut t, mut agg) = (cash(100), cash(2), 102 * S);
    let next = stage_fees(
        &mut ph,
        &market(10, -2),
        SIZE,
        [PRICE, PRICE],
        FeeRole::Maker,
        &mut m,
        &mut t,
        None,
        None,
        &mut agg,
        102,
        [false, false],
    )
    .unwrap();
    assert_eq!(
        (next, t.cash_numerator, m.cash_numerator, agg),
        (0, 0, 102 * S, 102 * S)
    );
    assert_eq!(
        ph.taker.slots[0],
        PendingGainSlot {
            ticket: 1,
            amount: (2 * S) as u128,
            fee: (8 * S) as u128
        }
    );
    assert_eq!(
        (ph.ledger.pending_gain_total, ph.report.gain[1]),
        ((10 * S) as u128, (2 * S) as u128)
    );
    // An older entry too small for the net 8 refuses the close, unchanged.
    let mut ph = older_entries(&[7]);
    let before = (ph.taker.clone(), ph.ledger.clone());
    let (mut m, mut t, mut agg) = (cash(100), cash(2), 102 * S);
    health(stage_fees(
        &mut ph,
        &market(10, -2),
        SIZE,
        [PRICE, PRICE],
        FeeRole::Maker,
        &mut m,
        &mut t,
        None,
        None,
        &mut agg,
        102,
        [false, false],
    ));
    assert_eq!((ph.taker.clone(), ph.ledger.clone()), before);
}

#[test]
fn an_increasing_fill_never_defers_its_fee_into_an_older_entry() {
    let mut ph = older_entries(&[10]);
    refused_unchanged(&mut ph, 0, [false, true]);
}

#[test]
fn with_an_overflow_the_fee_waits_in_the_overflow() {
    // Eight full slots of one unit and an older overflow of 5.
    let mut ph = older_entries(&[1; MAX_PENDING_GAIN_SLOTS]);
    ph.taker.overflow = (5 * S) as u128;
    ph.ledger.pending_gain_total += (5 * S) as u128;
    let slots = ph.taker.slots;
    let (mut m, mut t, mut agg) = (cash(100), cash(0), 100 * S);
    stage_fees(
        &mut ph,
        &market(4, 0),
        SIZE,
        [PRICE, PRICE],
        FeeRole::Maker,
        &mut m,
        &mut t,
        None,
        None,
        &mut agg,
        100,
        [false, false],
    )
    .unwrap();
    assert_eq!(
        (ph.taker.slots, ph.taker.overflow, ph.taker.overflow_fee),
        (slots, (S) as u128, (4 * S) as u128)
    );
    assert_eq!(
        (ph.ledger.pending_gain_total, ph.report.gain[1]),
        ((13 * S) as u128, (9 * S) as u128)
    );
}

#[test]
fn a_fee_above_this_fills_gain_takes_the_rest_from_older_gain_in_the_same_entry() {
    // Full slots and an older overflow of 3; this fill's gain of 2 joins it.
    // The fee of 4 exceeds the 2 but fits the overflow's 5: it waits there,
    // and only the 2 taken from this fill's gain leave `fresh`.
    let mut ph = older_entries(&[1; MAX_PENDING_GAIN_SLOTS]);
    ph.taker.overflow = (3 * S) as u128;
    ph.ledger.pending_gain_total += (3 * S) as u128;
    ph.deposited = 98;
    let (c, total) = run(&mut ph, [100, 0], [98, 2], 100);
    assert_eq!(
        (c, total, ph.taker.overflow, ph.fresh[1]),
        ([98, 0], 98, (5 * S) as u128, (2 * S) as u128)
    );
    let (mut m, mut t, mut agg) = (cash(c[0]), cash(c[1]), total * S);
    stage_fees(
        &mut ph,
        &market(4, 0),
        SIZE,
        [PRICE, PRICE],
        FeeRole::Maker,
        &mut m,
        &mut t,
        None,
        None,
        &mut agg,
        98,
        [false, false],
    )
    .unwrap();
    assert_eq!(
        (ph.taker.overflow, ph.taker.overflow_fee, ph.fresh[1]),
        ((S) as u128, (4 * S) as u128, 0)
    );
    assert_eq!(ph.ledger.pending_gain_total, (13 * S) as u128);
}

// ---- Two slot prices and the maker slot charged as a taker ----

#[test]
fn a_maker_slot_charged_as_taker_defers_its_fee_on_a_rebate_market() {
    // Both sides close winning positions with no cash: the maker realises 30
    // and the taker 15, all queued because nothing is free.
    let mut ph = state(0);
    let (c, total) = run(&mut ph, [0, 0], [30, 15], 45);
    // The realised gains wait in the queue, not in cash or the pool aggregate.
    assert_eq!((c, total), ([0, 0], 0));
    let gain_total = ph.ledger.pending_gain_total;
    assert_eq!(gain_total, (45 * S) as u128);
    let tickets = (ph.maker.slots[0].ticket, ph.taker.slots[0].ticket);
    let (mut m, mut t, mut agg) = (cash(0), cash(0), total * S);
    // Taker 10 bps, maker rebate 2 bps; the maker slot is charged as a taker
    // at its own price (2x PRICE: 20 atoms) and the taker slot at PRICE (10).
    let next = stage_fees(
        &mut ph,
        &market(10, -2),
        SIZE,
        [2 * PRICE, PRICE],
        FeeRole::Taker,
        &mut m,
        &mut t,
        None,
        None,
        &mut agg,
        0,
        [false, false],
    )
    .unwrap();
    // Nothing is paid in cash, no rebate is credited, nothing is booked yet.
    assert_eq!(
        (next, m.cash_numerator, t.cash_numerator, agg, ph.fees),
        (0, 0, 0, 0, 0)
    );
    assert_eq!(
        ph.maker.slots[0],
        PendingGainSlot {
            ticket: tickets.0,
            amount: (10 * S) as u128,
            fee: (20 * S) as u128
        }
    );
    assert_eq!(
        ph.taker.slots[0],
        PendingGainSlot {
            ticket: tickets.1,
            amount: (5 * S) as u128,
            fee: (10 * S) as u128
        }
    );
    // The queue total and order are unchanged; only the trader parts shrink.
    assert_eq!(ph.ledger.pending_gain_total, gain_total);
    assert_eq!(ph.report.gain, [(10 * S) as u128, (5 * S) as u128]);
}

#[test]
fn each_slot_pays_its_fee_at_its_own_price() {
    // Swapping the two prices changes which side pays 20 atoms and which 10, so
    // a slot priced from the other slot's price fails these exact values.
    for (role, maker_fee) in [
        (FeeRole::Maker, 6i128), // maker 3 bps at 2x PRICE
        (FeeRole::Taker, 20),    // taker 10 bps at 2x PRICE
    ] {
        let mut ph = state(200);
        let (mut m, mut t, mut agg) = (cash(100), cash(100), 200 * S);
        let next = stage_fees(
            &mut ph,
            &market(10, 3),
            SIZE,
            [2 * PRICE, PRICE],
            role,
            &mut m,
            &mut t,
            None,
            None,
            &mut agg,
            200,
            [true, true],
        )
        .unwrap();
        assert_eq!(
            (next, m.cash_numerator, t.cash_numerator, agg),
            (
                (maker_fee + 10) as u64,
                (100 - maker_fee) * S,
                90 * S,
                (190 - maker_fee) * S
            )
        );
    }
    // On a rebate market the maker role credits the rebate at the maker slot's
    // price (2 bps at 2x PRICE: 4) out of the taker's fee at PRICE (10).
    let mut ph = state(200);
    let (mut m, mut t, mut agg) = (cash(100), cash(100), 200 * S);
    let next = stage_fees(
        &mut ph,
        &market(10, -2),
        SIZE,
        [2 * PRICE, PRICE],
        FeeRole::Maker,
        &mut m,
        &mut t,
        None,
        None,
        &mut agg,
        200,
        [true, true],
    )
    .unwrap();
    assert_eq!(
        (next, m.cash_numerator, t.cash_numerator, agg),
        (6, 104 * S, 90 * S, 194 * S)
    );
}

/// State queued before the switch went off is never rewritten: an entry
/// and a pending loss recorded under netting stay as they are, and the next
/// fill under the policy in force (off) neither nets the queued entry nor
/// changes it.
#[test]
fn netting_switch_does_not_rewrite_queue() {
    assert!(!NET_LOSS_AGAINST_OWN_GAIN, "the policy in force");
    let mut ph = queued_behind_another_head();
    let slot = ph.taker.slots[0];
    let gains = ph.ledger.pending_gain_total;
    // The taker had 5 and loses 10 under the policy: 5 from USDaf, 5 pending.
    let (c, _) = run(&mut ph, [100, 5], [100, -5], 190);
    assert_eq!(c[1], -5);
    assert_eq!(
        ph.taker.slots[0], slot,
        "the queued entry keeps its amount and ticket"
    );
    assert_eq!(ph.ledger.pending_gain_total, gains);
    // A later fill with nothing realised changes nothing either.
    let (c, _) = run(&mut ph, [100, -5], [100, -5], 190);
    assert_eq!(c[1], -5);
    assert_eq!(ph.taker.slots[0], slot);
    assert_eq!(ph.taker.recorded_loss, (5 * S) as u128);
}

// ---- The phases at a settlement rate (the in-flight split) ----

mod at_a_rate {
    use super::*;
    use crate::math::settlement_rate as conv;
    use crate::math::share_ledger::{fee_atoms, Bucket};
    use proptest::prelude::*;

    const R105: u64 = 1_050_000_000;
    const R106: u64 = 1_060_000_000;
    /// One dollar (one share) in cash units.
    const D: i128 = 1_000_000 * S;

    struct Fill {
        ph: PhaseState,
        m: FundingCashState,
        t: FundingCashState,
        totals: FundingTotals,
    }

    /// Both sides hold `shares` (cash scale) as their cross buckets and the
    /// pool `other` shares more; custody is every share, in atoms, and no
    /// fee is booked. The kernel's cash and total are loaded at `rate`.
    fn fill(rate: u64, shares: [i128; 2], other: i128) -> Fill {
        let held = shares[0] + shares[1] + other;
        let mut ph = state(u64::try_from(held / S).unwrap());
        ph.rated = RatedCross::at(rate);
        let pool = PoolTotals {
            shares: held,
            usd: 0,
            carry: 0,
        };
        let stored = shares.map(|s| Bucket { shares: s, usd: 0 });
        let (views, total) = ph.rated.load(stored, pool).unwrap();
        let cash = |v: i128| FundingCashState {
            cash_numerator: v,
            remainder: 0,
        };
        ph.before = [cash(views[0]), cash(views[1])];
        Fill {
            ph,
            m: cash(views[0]),
            t: cash(views[1]),
            totals: FundingTotals {
                cash_numerator: total,
                remainder: 0,
            },
        }
    }

    impl Fill {
        /// The kernel moved `pnl` from the maker to the taker; the phases run.
        fn trade(&mut self, pnl: i128) {
            self.m.cash_numerator -= pnl;
            self.t.cash_numerator += pnl;
            let (mut cm, mut ct) = (self.m, self.t);
            apply(
                &mut self.ph,
                [&mut self.m, &mut self.t],
                [&mut cm, &mut ct],
                [false, false],
                &mut self.totals,
            )
            .unwrap();
        }

        fn fees(&mut self, schedule: FeeSchedule, size: u64, price: u64) -> Result<u64> {
            let mut agg = self.totals.cash_numerator;
            let backing = self.ph.deposited;
            let r = stage_fees(
                &mut self.ph,
                &schedule,
                size,
                [price, price],
                FeeRole::Maker,
                &mut self.m,
                &mut self.t,
                None,
                None,
                &mut agg,
                backing,
                [false, false],
            );
            self.totals.cash_numerator = agg;
            r
        }

        fn pool(&mut self) -> PoolTotals {
            self.ph
                .rated
                .pool_totals([&mut self.m, &mut self.t], &mut self.totals)
                .unwrap()
        }

        fn bucket(&self, i: usize) -> Bucket {
            self.ph.rated.bucket[i]
        }
    }

    fn ceil_shares(usd: i128, rate: u64) -> i128 {
        conv::usd_to_shares_ceil(usd as u128, rate).unwrap() as i128
    }

    fn floor_shares(usd: i128, rate: u64) -> i128 {
        conv::usd_to_shares_floor(usd as u128, rate).unwrap() as i128
    }

    /// Design §10 examples 2 and 3: the loser of $105 pays `ceil(105 / R)`
    /// shares and the winner, paid in the same fill, receives
    /// `floor(105 / R)`: 100 / 100 at 1.05, 99.056604 / 99.056603 at 1.06.
    /// The queue is cleared by the whole $105; the dust stays free.
    #[test]
    fn worked_examples_two_and_three() {
        for rate in [R105, R106] {
            let mut f = fill(rate, [1_000 * D, 0], 0);
            f.trade(105 * D);
            let lost = ceil_shares(105 * D, rate);
            let paid = floor_shares(105 * D, rate);
            assert_eq!(
                f.bucket(0),
                Bucket {
                    shares: 1_000 * D - lost,
                    usd: 0
                }
            );
            assert_eq!(
                f.bucket(1),
                Bucket {
                    shares: paid,
                    usd: 0
                }
            );
            assert_eq!(f.ph.rated.loss_shares, [lost as u128, 0]);
            assert_eq!(f.ph.rated.paid_shares, [0, paid as u128]);
            assert_eq!(f.ph.report.paid, [0, (105 * D) as u128]);
            assert_eq!(f.ph.ledger.pending_gain_total, 0);
            if rate == R105 {
                assert_eq!((lost, paid), (100 * D, 100 * D));
            } else {
                assert_eq!((lost, paid), (99_056_603_773_585, 99_056_603_773_584));
            }
            // The kernel's cash is each bucket's value at the rate.
            let pool = f.pool();
            assert_eq!(f.m.cash_numerator, f.bucket(0).view(rate).unwrap());
            assert_eq!(f.t.cash_numerator, f.bucket(1).view(rate).unwrap());
            assert_eq!(pool.shares, 1_000 * D - lost + paid);
            assert_eq!(pool.usd, 0);
        }
    }

    /// E24 and E25: a loss above the loser's shares takes them all and
    /// leaves the rest as a USD pending loss; the winner is paid every free
    /// share and the queue falls by their value; the rest waits.
    #[test]
    fn loss_beyond_shares_and_partial_payout() {
        let mut f = fill(R105, [50 * D, 0], 0);
        f.trade(80 * D);
        // $52.50 of the loss is covered by the 50 shares; $27.50 is owed.
        assert_eq!(
            f.bucket(0),
            Bucket {
                shares: 0,
                usd: -(27 * D + D / 2)
            }
        );
        assert_eq!(f.ph.maker.recorded_loss, (27 * D + D / 2) as u128);
        assert_eq!(
            f.bucket(1),
            Bucket {
                shares: 50 * D,
                usd: 0
            }
        );
        assert_eq!(f.ph.report.paid[1], (52 * D + D / 2) as u128);
        assert_eq!(f.ph.taker.pending_gain().unwrap(), (27 * D + D / 2) as u128);
        // Nothing is free: every share backs the taker's balance, and the
        // owed loss cancels the pending loss in the claims.
        let pool = f.pool();
        let free = crate::math::share_ledger::free_shares(
            f.ph.deposited,
            f.ph.fees,
            pool,
            f.ph.ledger.pending_loss_total,
            0,
            R105,
        )
        .unwrap();
        assert_eq!(free, 0);
    }

    /// Design §10 example 4: a $5 taker fee at 1.05 costs the taker
    /// 4.761905 shares; a $1 maker rebate pays the maker 0.952380 out of the
    /// reserve, which nets 3.809525.
    #[test]
    fn worked_example_four_fees() {
        let mut f = fill(R105, [1_000 * D, 1_000 * D], 0);
        f.trade(0);
        let schedule = FeeSchedule {
            taker_ppm: 500,
            maker_ppm: -100,
            designated: false,
        };
        // 10^13 × 1,000 notional atoms: $10,000.
        let next = f.fees(schedule, 10_000_000_000_000, 1_000).unwrap();
        assert_eq!(next, 3_809_525);
        assert_eq!(f.ph.report.fee_atoms, [952_380, 4_761_905]);
        assert_eq!(f.bucket(1).shares, 1_000 * D - 4_761_905 * S);
        assert_eq!(f.bucket(0).shares, 1_000 * D + 952_380 * S);
        // No share is created: the reserve's atoms are the shares that left.
        let pool = f.pool();
        assert_eq!(pool.shares + i128::from(next) * S, 2_000 * D);
    }

    /// E28: a fee of one USD atom costs one whole share atom at 1.05 (it is
    /// worth 0.95 atom), and the reserve receives that atom. A zero fee
    /// moves nothing.
    #[test]
    fn sub_atom_and_zero_fees() {
        let mut f = fill(R105, [1_000 * D, 1_000 * D], 0);
        f.trade(0);
        let next = f.fees(market(1, 1), SIZE, PRICE).unwrap();
        assert_eq!(next, 2);
        assert_eq!(f.ph.report.fee_atoms, [1, 1]);
        assert_eq!(f.bucket(0).shares, 1_000 * D - S);
        let mut f = fill(R105, [1_000 * D, 1_000 * D], 0);
        f.trade(0);
        assert_eq!(f.fees(market(0, 0), SIZE, PRICE).unwrap(), 0);
        assert_eq!(f.ph.report.fee_atoms, [0, 0]);
        assert_eq!(
            (f.bucket(0).shares, f.bucket(1).shares),
            (1_000 * D, 1_000 * D)
        );
    }

    /// A non-increasing winner with no cash at 1.05 leaves its whole fee
    /// inside its queued gain, in USD atoms; with some shares it pays what
    /// their whole atoms cover and leaves the rest. The atoms it pays never
    /// exceed what it can spend.
    #[test]
    fn deferred_fee_at_a_rate() {
        // The taker holds 3 share atoms and wins $10 while nothing is free.
        let mut f = fill(R105, [0, 3 * S], 0);
        f.ph.deposited = 3;
        f.trade(10 * S);
        assert_eq!(f.ph.taker.pending_gain().unwrap(), (10 * S) as u128);
        // A 4-atom (USD) fee: 3 share atoms pay floor(3 × 1.05) = 3 USD
        // atoms (costing ceil(3 / 1.05) = 3 share atoms); 1 waits.
        let next = f.fees(market(4, 0), SIZE, PRICE).unwrap();
        assert_eq!(next, 3);
        assert_eq!(f.ph.report.fee_atoms[1], 3);
        assert_eq!(f.bucket(1).shares, 0);
        assert_eq!(f.ph.taker.slots[0].fee, S as u128);
        assert_eq!(f.ph.taker.slots[0].amount, (9 * S) as u128);
    }

    /// A rate below par: one share atom pays no whole USD atom of a fee
    /// (`floor(0.95)` = 0), so the whole fee waits in the queued gain.
    #[test]
    fn below_par_a_single_atom_pays_no_fee_atom() {
        let mut f = fill(950_000_000, [0, S], 0);
        f.ph.deposited = 1;
        f.trade(10 * S);
        let next = f.fees(market(1, 0), SIZE, PRICE).unwrap();
        assert_eq!(next, 0);
        assert_eq!(f.bucket(1).shares, S);
        assert_eq!(f.ph.taker.slots[0].fee, S as u128);
    }

    proptest! {
        /// E23 at the phases: one pair fill at one rate, with fees, never
        /// creates a share (the pool's shares plus the reserve's atoms never
        /// grow), every bucket stays split, and the custody floor still holds.
        #[test]
        fn rated_pair_never_creates_shares(
            ms in 0i128..1_000_000_000,
            ts in 0i128..1_000_000_000,
            other in 0i128..1_000_000_000,
            pnl in -2_000_000_000i128..2_000_000_000,
            taker_bps in 0u16..50,
            maker_bps in -10i16..20,
            rate in 500_000_000u64..2_000_000_000,
        ) {
            let (ms, ts, other) = (ms * S, ts * S, other * S);
            let mut f = fill(rate, [ms, ts], other);
            let before = ms + ts + other;
            f.trade(pnl * S / 1000);
            let schedule = market(taker_bps, maker_bps.max(-(taker_bps as i16)));
            let reserve = match f.fees(schedule, SIZE, PRICE) {
                Ok(r) => r,
                // A side short of its fee is refused, as at par.
                Err(_) => return Ok(()),
            };
            let pool = f.pool();
            prop_assert!(pool.shares + i128::from(reserve) * S <= before);
            for i in 0..2 {
                let b = f.bucket(i);
                prop_assert!(b.shares >= 0 && b.usd <= 0 && (b.shares == 0 || b.usd == 0));
            }
            prop_assert!(crate::math::share_ledger::require_floor(
                f.ph.deposited,
                reserve,
                pool,
                f.ph.ledger.pending_loss_total,
                rate,
            )
            .is_ok());
        }
    }

    // ---- Isolated compartments (USD) at a rate ----

    const R095: u64 = 950_000_000;

    /// A fill whose sides may settle in an isolated compartment (USD):
    /// `comp[i]` is side `i`'s compartment, `cross[i]` its cross cash (the
    /// view of its share bucket).
    struct Iso {
        ph: PhaseState,
        comp: [FundingCashState; 2],
        cross: [FundingCashState; 2],
        isolated: [bool; 2],
        totals: FundingTotals,
    }

    /// Side `i` holds `shares[i]` cross shares and, when `comp[i]` is set,
    /// that much USD in its compartment; custody backs every share and
    /// every compartment dollar at the rate (rounded up to whole atoms).
    fn iso(rate: u64, comp: [Option<i128>; 2], shares: [i128; 2], other: i128) -> Iso {
        let held = shares[0] + shares[1] + other;
        let usd: i128 = comp.iter().map(|c| c.unwrap_or(0)).sum();
        let backing = held + ceil_shares(usd, rate);
        let mut ph = state(u64::try_from((backing + S - 1) / S).unwrap());
        ph.rated = RatedCross::at(rate);
        let pool = PoolTotals {
            shares: held,
            usd,
            carry: 0,
        };
        let stored = shares.map(|s| Bucket { shares: s, usd: 0 });
        let (views, total) = ph.rated.load(stored, pool).unwrap();
        let at = |v: i128| FundingCashState {
            cash_numerator: v,
            remainder: 0,
        };
        let comp_cash = comp.map(|c| at(c.unwrap_or(0)));
        let cross = [at(views[0]), at(views[1])];
        let isolated = comp.map(|c| c.is_some());
        ph.before = [0, 1].map(|i| if isolated[i] { comp_cash[i] } else { cross[i] });
        Iso {
            ph,
            comp: comp_cash,
            cross,
            isolated,
            totals: FundingTotals {
                cash_numerator: total,
                remainder: 0,
            },
        }
    }

    impl Iso {
        /// The kernel moved `pnl` from the maker's settled bucket to the
        /// taker's; the phases run.
        fn trade(&mut self, pnl: i128) {
            let [cm, ct] = &mut self.comp;
            let [xm, xt] = &mut self.cross;
            let (sm, cm2): (&mut FundingCashState, &mut FundingCashState) =
                if self.isolated[0] { (cm, xm) } else { (xm, cm) };
            let (st, ct2): (&mut FundingCashState, &mut FundingCashState) =
                if self.isolated[1] { (ct, xt) } else { (xt, ct) };
            sm.cash_numerator -= pnl;
            st.cash_numerator += pnl;
            apply(
                &mut self.ph,
                [sm, st],
                [cm2, ct2],
                self.isolated,
                &mut self.totals,
            )
            .unwrap();
        }

        fn fees(&mut self, schedule: FeeSchedule, size: u64, price: u64) -> Result<u64> {
            let mut agg = self.totals.cash_numerator;
            let backing = self.ph.deposited;
            let [cm, ct] = &mut self.comp;
            let [xm, xt] = &mut self.cross;
            let sm = if self.isolated[0] { cm } else { xm };
            let st = if self.isolated[1] { ct } else { xt };
            let r = stage_fees(
                &mut self.ph,
                &schedule,
                size,
                [price, price],
                FeeRole::Maker,
                sm,
                st,
                None,
                None,
                &mut agg,
                backing,
                [false, false],
            );
            self.totals.cash_numerator = agg;
            r
        }

        /// The kernel moves `d` (USD) of side `i`'s cross cash into its
        /// compartment (an allocation; a negative `d` is a release).
        fn allocate(&mut self, i: usize, d: i128) {
            self.cross[i].cash_numerator -= d;
            self.comp[i].cash_numerator += d;
        }

        fn pool(&mut self) -> PoolTotals {
            let [m, t] = &mut self.cross;
            self.ph.rated.pool_totals([m, t], &mut self.totals).unwrap()
        }

        fn bucket(&self, i: usize) -> Bucket {
            self.ph.rated.bucket[i]
        }

        /// No share or atom from nothing: the pool's claims (shares, USD
        /// at the rate rounded up) and the reserve fit in custody.
        fn solvent(&mut self, reserve: u64) {
            let pool = self.pool();
            let loss = self.ph.ledger.pending_loss_total;
            crate::math::share_ledger::require_floor(
                self.ph.deposited,
                reserve,
                pool,
                loss,
                self.ph.rated.rate,
            )
            .unwrap();
        }
    }

    /// An isolated winner's gain from this fill is paid into its
    /// compartment in USD when the shares backing it, `ceil(G / R)`, are
    /// free: the loser's `ceil(105 / R)` shares free them. No share moves
    /// into the winner's cross bucket.
    #[test]
    fn compartment_gain_paid_in_full_at_a_rate() {
        for rate in [R105, R095] {
            let mut f = iso(rate, [None, Some(100 * D)], [1_000 * D, 0], 0);
            f.trade(105 * D);
            let lost = ceil_shares(105 * D, rate);
            if rate == R105 {
                assert_eq!(lost, 100 * D);
            } else {
                assert_eq!(lost, 110_526_315_789_474);
            }
            assert_eq!(f.bucket(0).shares, 1_000 * D - lost);
            assert_eq!(f.comp[1].cash_numerator, 205 * D);
            assert_eq!(f.bucket(1), Bucket::default());
            assert_eq!(f.ph.report.paid, [0, (105 * D) as u128]);
            assert_eq!(f.ph.rated.paid_shares, [0, 0]);
            assert_eq!(f.ph.ledger.pending_gain_total, 0);
            assert_eq!(f.ph.fresh, [0, 0]);
            let pool = f.pool();
            assert_eq!((pool.shares, pool.usd), (1_000 * D - lost, 205 * D));
            f.solvent(0);
        }
    }

    /// E25 into a compartment: with fewer free shares than the gain needs,
    /// the compartment receives their value rounded down and the rest of
    /// the gain stays queued.
    #[test]
    fn compartment_gain_paid_in_part_at_a_rate() {
        // The cross loser holds 50 shares; at 1.05 they cover $52.50 of
        // its $80 loss, and free exactly those 50 shares.
        let mut f = iso(R105, [None, Some(0)], [50 * D, 0], 0);
        f.trade(80 * D);
        assert_eq!(
            f.bucket(0),
            Bucket {
                shares: 0,
                usd: -(27 * D + D / 2)
            }
        );
        assert_eq!(f.comp[1].cash_numerator, 52 * D + D / 2);
        assert_eq!(f.ph.report.paid[1], (52 * D + D / 2) as u128);
        assert_eq!(f.ph.taker.pending_gain().unwrap(), (27 * D + D / 2) as u128);
        assert_eq!(f.ph.fresh[1], (27 * D + D / 2) as u128);
        let pool = f.pool();
        assert_eq!((pool.shares, pool.usd), (0, 25 * D));
        f.solvent(0);
        // At 0.95 the same 50 shares are worth $47.50: that is what the
        // compartment receives, and $32.50 waits.
        let mut f = iso(R095, [None, Some(0)], [50 * D, 0], 0);
        f.trade(80 * D);
        assert_eq!(f.comp[1].cash_numerator, 47 * D + D / 2);
        assert_eq!(f.ph.taker.pending_gain().unwrap(), (32 * D + D / 2) as u128);
        f.solvent(0);
    }

    /// A fee paid from a compartment costs the USD value of its whole atoms
    /// rounded up; a rebate into a compartment pays the value of its whole
    /// atoms rounded down. The reserve books exactly the atoms.
    #[test]
    fn compartment_fee_rounds_up_and_rebate_rounds_down() {
        let schedule = FeeSchedule {
            taker_ppm: 500,
            maker_ppm: -100,
            designated: false,
        };
        // $5 taker fee, $1 maker rebate on $10,000 of notional.
        let size = 10_000_000_000_000;
        let mut f = iso(R105, [Some(100 * D), Some(100 * D)], [0, 0], 0);
        f.trade(0);
        let next = f.fees(schedule, size, 1_000).unwrap();
        assert_eq!(f.ph.report.fee_atoms, [952_380, 4_761_905]);
        assert_eq!(next, 4_761_905 - 952_380);
        // ceil(4.761905 × 1.05) = $5.00000025; floor(0.952380 × 1.05) =
        // $0.999999.
        assert_eq!(f.comp[1].cash_numerator, 100 * D - 5_000_000_250_000);
        assert_eq!(f.comp[0].cash_numerator, 100 * D + 999_999_000_000);
        // No share moved and none was created.
        let pool = f.pool();
        assert_eq!(pool.shares, 0);
        assert_eq!(pool.usd, 200 * D - 5_000_000_250_000 + 999_999_000_000);
        f.solvent(next);
        // At 0.95: ceil(5 / 0.95) = 5.263158 atoms cost $5.0000001;
        // floor(1 / 0.95) = 1.052631 atoms pay $0.99999945.
        let mut f = iso(R095, [Some(100 * D), Some(100 * D)], [0, 0], 0);
        f.trade(0);
        let next = f.fees(schedule, size, 1_000).unwrap();
        assert_eq!(f.ph.report.fee_atoms, [1_052_631, 5_263_158]);
        assert_eq!(f.comp[1].cash_numerator, 100 * D - 5_000_000_100_000);
        assert_eq!(f.comp[0].cash_numerator, 100 * D + 999_999_450_000);
        f.solvent(next);
    }

    /// An allocation from cross into a compartment is a USD debit of the
    /// cross bucket (`ceil(d / R)` shares); a release back to cross is
    /// a USD credit (`floor(r / R)` shares).
    #[test]
    fn allocation_and_release_convert_at_the_rate() {
        for rate in [R105, R095] {
            let mut f = iso(rate, [Some(0), None], [100 * D, 0], 0);
            f.trade(0);
            f.allocate(0, 10 * D);
            f.pool();
            let taken = ceil_shares(10 * D, rate);
            assert_eq!(f.bucket(0).shares, 100 * D - taken);
            assert_eq!(f.comp[0].cash_numerator, 10 * D);
            f.allocate(0, -10 * D);
            let pool = f.pool();
            let back = floor_shares(10 * D, rate);
            assert_eq!(f.bucket(0).shares, 100 * D - taken + back);
            assert_eq!((pool.shares, pool.usd), (100 * D - taken + back, 0));
            if rate == R105 {
                assert_eq!((taken, back), (9_523_809_523_810, 9_523_809_523_809));
            } else {
                assert_eq!((taken, back), (10_526_315_789_474, 10_526_315_789_473));
            }
            f.solvent(0);
        }
    }

    /// Design §10 examples 1-4 as literal values (share units: 10^-12
    /// share; the design shows them to the atom, 10^-6).
    #[test]
    fn worked_examples_one_to_four_literal() {
        // 1. 1,000 shares deposited are worth $1,050.00 at 1.05.
        assert_eq!(
            Bucket {
                shares: 1_000_000_000_000_000,
                usd: 0
            }
            .view(R105)
            .unwrap(),
            1_050_000_000_000_000
        );
        // 2a. A $105 loss at 1.05 takes 100.000000 shares.
        let mut f = fill(R105, [1_000_000_000_000_000, 0], 0);
        f.trade(105_000_000_000_000);
        assert_eq!(f.bucket(0).shares, 900_000_000_000_000);
        // 2b/3. At 1.06 it takes 99.056603773585 (99.056604 to the atom);
        // the winner is paid 99.056603773584 (99.056603); one unit of dust
        // stays free. The loser keeps 900.943396226415 shares, worth
        // $954.999999999999 ($955.00 to the cent).
        let mut f = fill(R106, [1_000_000_000_000_000, 0], 0);
        f.trade(105_000_000_000_000);
        assert_eq!(f.bucket(0).shares, 900_943_396_226_415);
        assert_eq!(f.bucket(1).shares, 99_056_603_773_584);
        assert_eq!(f.bucket(0).view(R106).unwrap(), 954_999_999_999_999);
        let pool = f.pool();
        assert_eq!(pool.shares, 999_999_999_999_999);
        // 4. A $5 taker fee and a $1 maker rebate at 1.05: 4.761905 atoms
        // in, 0.952380 out, 3.809525 net to the reserve.
        let mut f = fill(R105, [1_000_000_000_000_000, 1_000_000_000_000_000], 0);
        f.trade(0);
        let schedule = FeeSchedule {
            taker_ppm: 500,
            maker_ppm: -100,
            designated: false,
        };
        assert_eq!(
            f.fees(schedule, 10_000_000_000_000, 1_000).unwrap(),
            3_809_525
        );
        assert_eq!(f.bucket(1).shares, 995_238_095_000_000);
        assert_eq!(f.bucket(0).shares, 1_000_952_380_000_000);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]
        /// Many fills between the same two traders at one rate (1.05
        /// or 0.95), with fees and queued gains carried from fill to fill.
        /// After every fill: the pool's shares are the buckets' sum, every
        /// bucket is split, the reserve and every claim fit in custody (the
        /// free shares are never negative), the queue total is the
        /// accounts' sum, and no share or atom is created.
        #[test]
        fn rated_fills_keep_custody(
            up in any::<bool>(),
            start in proptest::collection::vec(0i128..2_000, 2),
            other in 0i128..500,
            steps in proptest::collection::vec(
                (-3_000i128..3_000, 0u16..40, -5i16..15),
                1..24,
            ),
        ) {
            let rate = if up { R105 } else { R095 };
            let mut buckets = [
                Bucket { shares: start[0] * D, usd: 0 },
                Bucket { shares: start[1] * D, usd: 0 },
            ];
            let other = other * D;
            let held = buckets[0].shares + buckets[1].shares + other;
            let deposited = u64::try_from(held / S).unwrap();
            let mut reserve = 0u64;
            let mut queue = (settlement(), settlement(), state(0).ledger);
            for (k, (pnl, tbps, mbps)) in steps.into_iter().enumerate() {
                let mut ph = state(deposited);
                ph.fees = reserve;
                ph.maker = queue.0.clone();
                ph.taker = queue.1.clone();
                ph.ledger = queue.2.clone();
                ph.first_ticket = ph.ledger.next_ticket;
                ph.rated = RatedCross::at(rate);
                let pool = PoolTotals {
                    shares: buckets[0].shares + buckets[1].shares + other,
                    usd: buckets[0].usd + buckets[1].usd,
                    carry: 0,
                };
                let (views, total) = ph.rated.load(buckets, pool).unwrap();
                let at = |v: i128| FundingCashState { cash_numerator: v, remainder: 0 };
                ph.before = [at(views[0]), at(views[1])];
                let mut f = Fill {
                    ph,
                    m: at(views[0]),
                    t: at(views[1]),
                    totals: FundingTotals { cash_numerator: total, remainder: 0 },
                };
                f.trade(pnl * D / 10);
                let schedule = market(tbps, mbps.max(-(tbps as i16)));
                let next = match f.fees(schedule, SIZE * 1_000, PRICE) {
                    Ok(r) => r,
                    // A side short of its fee is refused; nothing is written.
                    Err(_) => continue,
                };
                let pool = f.pool();
                buckets = [f.bucket(0), f.bucket(1)];
                reserve = next;
                queue = (f.ph.maker.clone(), f.ph.taker.clone(), f.ph.ledger.clone());
                prop_assert_eq!(pool.shares, buckets[0].shares + buckets[1].shares + other, "step {}", k);
                for b in &buckets {
                    prop_assert!(b.shares >= 0 && b.usd <= 0 && (b.shares == 0 || b.usd == 0));
                }
                prop_assert!(reserve <= deposited);
                prop_assert!(crate::math::share_ledger::require_floor(
                    deposited,
                    reserve,
                    pool,
                    queue.2.pending_loss_total,
                    rate,
                )
                .is_ok(), "floor at step {}", k);
                // No share or atom from nothing: what the pool holds plus
                // the reserve never passes what was deposited.
                prop_assert!(pool.shares + i128::from(reserve) * S <= held, "step {}", k);
                prop_assert_eq!(
                    queue.2.pending_gain_total,
                    queue.0.pending_total().unwrap() + queue.1.pending_total().unwrap()
                );
                prop_assert_eq!(
                    queue.2.pending_loss_total,
                    queue.0.recorded_loss + queue.1.recorded_loss
                );
            }
        }
    }

    /// At par the rated phases give exactly the par split of the old cash.
    #[test]
    fn at_par_the_buckets_are_the_par_split() {
        let mut f = fill(PAR, [100 * S, 100 * S], 0);
        f.trade(130 * S);
        let pool = f.pool();
        // The maker owes 30; the taker was paid 100 (all that was free).
        assert_eq!(
            f.bucket(0),
            Bucket {
                shares: 0,
                usd: -30 * S
            }
        );
        assert_eq!(
            f.bucket(1),
            Bucket {
                shares: 200 * S,
                usd: 0
            }
        );
        assert_eq!(pool.shares + pool.usd, f.totals.cash_numerator);
        let _ = fee_atoms;
    }
}
