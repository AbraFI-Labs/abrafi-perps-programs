use super::*;

fn lot(target: u64, locked: u64) -> CollateralLot {
    CollateralLot {
        version: 1,
        bump: 255,
        trader_account: Pubkey::new_unique(),
        collateral_mint: Pubkey::new_unique(),
        lot_id: 1,
        kind: LotKind::ForcedLiquidation,
        liquidation_event: Pubkey::new_unique(),
        opened_ts: 0,
        max_discount_bps: 1_500,
        ramp_secs: 7_200,
        haircut_bps: 1_000,
        target_proceeds: target,
        quantity_locked: locked,
        quantity_sold: 0,
        proceeds_total: 0,
        min_price_6dec: 0,
        expiry_ts: 0,
        fills: 0,
        rent_payer: Pubkey::new_unique(),
        collateral_decimals: 9,
        reserved: [0; 31],
    }
}

fn dues(loan: u64, f1: u64, f2: u64) -> EventSale {
    EventSale {
        loan_due: loan,
        liquidation_fee_due: f1,
        auction_fee_due: f2,
        ..EventSale::default()
    }
}

fn event_with_lot() -> crate::state::LiquidationEvent {
    crate::state::LiquidationEvent {
        version: 1,
        bump: 0,
        trader_account: Pubkey::default(),
        pool: Pubkey::default(),
        policy_revision: 0,
        event_seq: 1,
        opened_slot: 0,
        opened_ts: 0,
        payer: Pubkey::default(),
        stage: LiquidationStage::Sale,
        trigger: Default::default(),
        last_fill_slot: 0,
        last_cover_slot: 0,
        last_progress_ts: 0,
        target: 0,
        pending_loss: 0,
        insurance_balance: 0,
        loan_value: 0,
        borrow_limit: 0,
        budget: 0,
        spent: 0,
        reserved_past_bankruptcy: 0,
        markets: vec![],
        lots: vec![EventLot { lot: Pubkey::new_from_array([1; 32]), mint: Pubkey::default() }],
        totals: Default::default(),
        snapshot: Default::default(),
        cover_outcome: 0,
        repaid_since_fill: false,
        sale: EventSale { loan_due: 1, liquidation_fee_due: 2, auction_fee_due: 3, last_sale_ts: 9, ..EventSale::default() },
        unsellable_mints: vec![],
        recovered_mints: vec![],
        recovered_value: 0,
        unsold_mint: Pubkey::default(),
        unsold_lots: 0,
        loss_adl_marks: Vec::new(),
        hand_off: false,
        backing_records: 0,
        recovery_released: 0,
    }
}

#[test]
fn sale_base_parts() {
    // Margin off: the whole loan and the whole pending loss.
    assert_eq!(sale_base(30, 500, false, 0).unwrap(), SaleBase { loss: 30, loan: 500 });
    assert_eq!(sale_base(30, 0, false, 0).unwrap(), SaleBase { loss: 30, loan: 0 });
    // Margin on: only the deficit above H, H floored to atoms.
    let h = 400 * CASH_PER_ATOM + CASH_PER_ATOM - 1;
    assert_eq!(sale_base(0, 500, true, h).unwrap().loan, 100);
    assert_eq!(sale_base(0, 400, true, h).unwrap().loan, 0, "secured: nothing");
    assert_eq!(sale_base(0, 401, true, h).unwrap().loan, 1);
    assert_eq!(sale_base(0, 5, true, u128::MAX).unwrap().loan, 0, "H beyond u64 atoms secures it");
    assert_eq!(sale_base(0, u64::MAX, true, 0).unwrap().loan, u64::MAX);
}

/// A loss left pending by a pool shortage is in the target once the account
/// is in Sale (flat and below maintenance): the base no longer reads the
/// cover's classification, so such an account never waits at Sale with a
/// zero target.
#[test]
fn sale_base_counts_every_pending_loss() {
    let base = sale_base(1_000, 0, true, 10_000 * CASH_PER_ATOM).unwrap();
    assert_eq!(base, SaleBase { loss: 1_000, loan: 0 });
    let t = sale_target(base.loss, base.loan, 100, 50, LotKind::ForcedLiquidation).unwrap();
    assert!(t.target > 1_000, "loss plus fees");
}

#[test]
fn lot_life_is_twice_the_ramp_and_checked() {
    assert_eq!(lot_expiry(1_000, 60).unwrap(), 1_120);
    assert_eq!(lot_expiry(0, 86_400).unwrap(), 172_800);
    assert!(lot_expiry(i64::MAX, 1).is_err());
}

#[test]
fn a_deficit_sale_cannot_converge_at_or_above_the_haircut() {
    assert!(deficit_cannot_converge(true, 1, 2_000, 2_000));
    assert!(deficit_cannot_converge(true, 1, 2_000, 1_000));
    assert!(!deficit_cannot_converge(true, 1, 1_999, 2_000));
    assert!(!deficit_cannot_converge(true, 0, 2_000, 0), "no loan part");
    assert!(!deficit_cannot_converge(false, 1, 2_000, 0), "collateral not counted");
    // A zero haircut sells only at the oracle price.
    assert!(!deficit_cannot_converge(true, 1, 0, 0), "discount 0 at haircut 0");
    assert!(deficit_cannot_converge(true, 1, 1, 0), "any discount above a zero haircut");
    assert!(!deficit_cannot_converge(true, 1, 0, 2_000));
}

#[test]
fn a_pool_short_loss_counts_only_below_maintenance() {
    assert!(loss_counts_below_mm(-1, 0));
    assert!(loss_counts_below_mm(99, 100));
    assert!(!loss_counts_below_mm(100, 100), "at maintenance: healthy");
    assert!(!loss_counts_below_mm(0, 0));
}

#[test]
fn locking_lowers_the_dues_and_records_the_parts() {
    let mint = Pubkey::new_from_array([7; 32]);
    let mut list = crate::state::FundingCollateral {
        version: crate::state::FUNDING_COLLATERAL_VERSION,
        epoch: 1,
        pool: Pubkey::default(),
        trader_account: Pubkey::default(),
        bump: 0,
        has_debt: true,
        balances: vec![],
    };
    let mut s = dues(500, 5, 3);
    lock_sale_proceeds(&mut list, &mut s, &mint, 200, 3).unwrap();
    assert_eq!((s.loan_due, s.auction_fee_due, s.liquidation_fee_due), (300, 0, 5));
    assert_eq!((s.loan_locked, s.auction_fee_locked), (200, 3));
    assert!(s.locked());
    assert_eq!(list.locked_proceeds(&mint), 203, "the emptied entry came back holding them");
    lock_sale_proceeds(&mut list, &mut s, &mint, 0, 0).unwrap();
    assert_eq!(list.locked_proceeds(&mint), 203, "nothing to lock changes nothing");
    assert!(lock_sale_proceeds(&mut list, &mut s, &mint, 301, 0).is_err(), "more than is due");
}

#[test]
fn every_mint_with_units_counts_until_it_is_moved() {
    let (a, b) = (Pubkey::new_from_array([1; 32]), Pubkey::new_from_array([2; 32]));
    let entry = |mint, amount| crate::state::FundingCollateralBalance { mint, amount, ..Default::default() };
    let list = crate::state::FundingCollateral {
        version: crate::state::FUNDING_COLLATERAL_VERSION,
        epoch: 1,
        pool: Pubkey::default(),
        trader_account: Pubkey::default(),
        bump: 0,
        has_debt: false,
        balances: vec![entry(a, 5), entry(b, 0)],
    };
    let mut e = event_with_lot();
    assert!(collateral_units_left(&list, &e));
    e.record_unsellable(a).unwrap();
    e.record_unsellable(a).unwrap();
    assert_eq!(e.unsellable_mints, vec![a], "recorded once");
    assert!(collateral_units_left(&list, &e), "a recorded unsellable still counts while held");
    // Once recovered for the event, what the trader still holds of it is
    // its surplus.
    let mut recovered = e.clone();
    recovered.record_recovered(a).unwrap();
    recovered.record_recovered(a).unwrap();
    assert_eq!(recovered.recovered_mints, vec![a], "recorded once");
    assert_eq!(
        collateral_units_left(&list, &recovered),
        list.balances.iter().any(|b| b.mint != a && b.amount > 0),
        "a recovered mint's surplus does not count"
    );
    let moved = crate::state::FundingCollateral { balances: vec![entry(b, 0)], ..list };
    assert!(!collateral_units_left(&moved, &e), "nothing held");
}

#[test]
fn need_counts_loss_loan_and_fees_capped_by_the_target() {
    let l = lot(520, 10);
    let s = dues(500, 10, 10);
    assert_eq!(sale_need(0, &s, 500, &l).unwrap(), 520);
    // The loan part is at most what the line owes now.
    assert_eq!(sale_need(0, &s, 200, &l).unwrap(), 220);
    // The fees set when the lot opened are raised after the loss and loan.
    assert_eq!(sale_need(0, &s, 0, &l).unwrap(), 20);
    assert_eq!(sale_need(0, &dues(0, 10, 10), 500, &l).unwrap(), 20);
    assert_eq!(sale_need(0, &dues(0, 0, 0), 500, &l).unwrap(), 0, "nothing left to raise");
    // Capped by the rest of the lot's target.
    let mut part = l;
    part.proceeds_total = 515;
    assert_eq!(sale_need(30, &s, 500, &part).unwrap(), 5);
    part.proceeds_total = 530;
    assert_eq!(sale_need(30, &s, 500, &part).unwrap(), 0, "the last unit overshot the target");
}

#[test]
fn the_rest_pays_loan_then_insurance_fee_then_auction_fee_then_surplus() {
    let s = dues(100, 7, 3);
    assert_eq!(
        par_split(115, 100, &s),
        Waterfall {
            loan: 100,
            liquidation_fee: 7,
            auction_fee: 3,
            insurance: 0,
            lender_loss: 0,
            adl_cover: 0,
            surplus: 5,
            locked: false,
            ..Waterfall::default()
        }
    );
    assert_eq!(
        par_split(105, 100, &s),
        Waterfall {
            loan: 100,
            liquidation_fee: 5,
            auction_fee: 0,
            insurance: 0,
            lender_loss: 0,
            adl_cover: 0,
            surplus: 0,
            locked: false,
            ..Waterfall::default()
        },
        "fees short"
    );
    assert_eq!(par_split(50, 100, &s), Waterfall { loan: 50, ..Waterfall::default() });
    // What cash and the line allow caps the loan; the fees still follow.
    assert_eq!(
        par_split(50, 20, &s),
        Waterfall {
            loan: 20,
            liquidation_fee: 7,
            auction_fee: 3,
            insurance: 0,
            lender_loss: 0,
            adl_cover: 0,
            surplus: 20,
            locked: false,
            ..Waterfall::default()
        }
    );
    assert_eq!(par_split(0, 100, &s), Waterfall::default());
}

/// The written-off loan a restored sale pays back comes after the loss,
/// the loan part and both fees, and only then is anything surplus.
#[test]
fn the_written_off_loan_is_paid_back_after_the_fees_and_before_the_surplus() {
    let s = EventSale { lender_loss_due: 50, ..dues(100, 7, 3) };
    assert_eq!(
        par_split(200, 100, &s),
        Waterfall {
            loan: 100,
            liquidation_fee: 7,
            auction_fee: 3,
            insurance: 0,
            lender_loss: 50,
            adl_cover: 0,
            surplus: 40,
            locked: false,
            ..Waterfall::default()
        }
    );
    assert_eq!(
        par_split(130, 100, &s),
        Waterfall {
            loan: 100,
            liquidation_fee: 7,
            auction_fee: 3,
            insurance: 0,
            lender_loss: 20,
            adl_cover: 0,
            surplus: 0,
            locked: false,
            ..Waterfall::default()
        },
        "short: the lenders get what is left after the fees"
    );
    // With only the written-off loan due (the loss and loan paid), all of it
    // goes back to the pool, the rest to the trader.
    let only = EventSale { lender_loss_due: 50, ..EventSale::default() };
    assert_eq!(par_split(60, 0, &only), Waterfall { lender_loss: 50, surplus: 10, ..Waterfall::default() });
    // It is part of what a purchase may still raise, and keeps the lot open.
    let mut l = lot(100, 10);
    l.target_proceeds = 1_000;
    assert_eq!(sale_need(0, &only, 0, &l).unwrap(), 50);
    assert!(!liquidation_lot_done(&l, 0, &only, 0));
    assert!(liquidation_lot_done(&l, 0, &EventSale::default(), 0));
}

/// For restored collateral after others paid for the event, the rest pays,
/// after the loan part and both fees, in the held claim's order: the
/// insurance fund's payments, then the written-off loan, then the loss-ADL
/// cover; only then is anything surplus.
#[test]
fn restored_collateral_repays_insurance_then_lenders_then_the_adl_cover() {
    let s = EventSale {
        insurance_due: 30,
        lender_loss_due: 50,
        adl_due: 20,
        ..dues(100, 7, 3)
    };
    assert_eq!(
        par_split(220, 100, &s),
        Waterfall {
            loan: 100,
            liquidation_fee: 7,
            auction_fee: 3,
            insurance: 30,
            lender_loss: 50,
            adl_cover: 20,
            surplus: 10,
            locked: false,
            ..Waterfall::default()
        }
    );
    assert_eq!(
        par_split(125, 100, &s),
        Waterfall {
            loan: 100,
            liquidation_fee: 7,
            auction_fee: 3,
            insurance: 15,
            ..Waterfall::default()
        },
        "short: the fund first"
    );
    assert_eq!(
        par_split(170, 100, &s),
        Waterfall {
            loan: 100,
            liquidation_fee: 7,
            auction_fee: 3,
            insurance: 30,
            lender_loss: 30,
            ..Waterfall::default()
        },
        "then the lenders"
    );
    assert_eq!(
        par_split(200, 100, &s),
        Waterfall {
            loan: 100,
            liquidation_fee: 7,
            auction_fee: 3,
            insurance: 30,
            lender_loss: 50,
            adl_cover: 10,
            ..Waterfall::default()
        },
        "then the cover"
    );
    // Each is part of what a purchase may still raise and keeps the lot open.
    let mut l = lot(100, 10);
    l.target_proceeds = 1_000;
    let fund_only = EventSale {
        insurance_due: 30,
        ..EventSale::default()
    };
    assert_eq!(sale_need(0, &fund_only, 0, &l).unwrap(), 30);
    assert!(!liquidation_lot_done(&l, 0, &fund_only, 0));
    let cover_only = EventSale {
        adl_due: 20,
        ..EventSale::default()
    };
    assert_eq!(sale_need(0, &cover_only, 0, &l).unwrap(), 20);
    assert!(!liquidation_lot_done(&l, 0, &cover_only, 0));
    assert_eq!(
        sale_need(0, &s, 500, &l).unwrap(),
        100 + 7 + 3 + 30 + 50 + 20
    );
}

#[test]
fn a_lot_repays_the_fund_only_what_is_unpaid_and_nothing_after_a_release() {
    let mut e = crate::instructions::auction::restore_recovered_collateral::tests::event_at(
        LiquidationStage::Sale,
    );
    assert_eq!(fund_repayment_dues(&e), (0, 0), "nothing paid");
    e.totals.insurance_paid = 100;
    e.totals.loss_adl_taken = 40;
    assert_eq!(fund_repayment_dues(&e), (100, 40));
    e.totals.insurance_repaid = 60;
    e.totals.adl_repaid = 40;
    assert_eq!(
        fund_repayment_dues(&e),
        (40, 0),
        "what a lot already paid back is not due again"
    );
    e.recovery_released = crate::state::RECOVERY_RELEASED_UNBACKED;
    assert_eq!(
        fund_repayment_dues(&e),
        (0, 0),
        "the held claim carries it after a release"
    );
}

#[test]
fn a_lot_repays_the_lenders_at_most_the_live_write_off_and_nothing_after_a_release() {
    let mut e = crate::instructions::auction::restore_recovered_collateral::tests::event_at(
        LiquidationStage::Sale,
    );
    assert_eq!(lender_loss_repayment_due(&e, 500), 0, "nothing written off");
    e.totals.lender_loss_recorded = 70;
    assert_eq!(lender_loss_repayment_due(&e, 500), 70);
    assert_eq!(
        lender_loss_repayment_due(&e, 30),
        30,
        "no more than the line record still shows written off"
    );
    assert_eq!(lender_loss_repayment_due(&e, 0), 0, "no record");
    e.totals.lender_loss_recovered = 50;
    assert_eq!(
        lender_loss_repayment_due(&e, 500),
        20,
        "less what was recovered"
    );
    e.recovery_released = crate::state::RECOVERY_RELEASED_UNBACKED;
    assert_eq!(
        lender_loss_repayment_due(&e, 500),
        0,
        "the held claim carries it after a release"
    );
}

#[test]
fn a_lender_part_the_record_no_longer_shows_passes_to_the_adl_cover_then_the_surplus() {
    let mut s = EventSale {
        lender_loss_due: 50,
        adl_due: 20,
        ..EventSale::default()
    };
    cap_lender_loss_due(&mut s, 80);
    assert_eq!(s.lender_loss_due, 50, "never raised");
    cap_lender_loss_due(&mut s, 10);
    assert_eq!(s.lender_loss_due, 10);
    let w = par_split(100, 0, &s);
    assert_eq!((w.lender_loss, w.adl_cover, w.surplus), (10, 20, 70));
}

#[test]
fn restored_claims_hold_the_event_only_while_units_could_pay_them() {
    let mint = Pubkey::new_from_array([3; 32]);
    let holding = |amount| crate::state::FundingCollateral {
        version: crate::state::FUNDING_COLLATERAL_VERSION,
        epoch: 1,
        pool: Pubkey::default(),
        trader_account: Pubkey::default(),
        bump: 0,
        has_debt: false,
        balances: vec![crate::state::FundingCollateralBalance {
            mint,
            amount,
            ..Default::default()
        }],
    };
    let mut e = crate::instructions::auction::restore_recovered_collateral::tests::event_at(
        LiquidationStage::Sale,
    );
    assert_eq!(restored_claim_dues(&e, None).unwrap(), 0, "nothing paid");
    assert!(!restored_claims_hold_the_event(&holding(5), &e, None).unwrap());
    e.totals.insurance_paid = 100;
    e.totals.loss_adl_taken = 40;
    e.totals.lender_loss_recorded = 70;
    assert_eq!(restored_claim_dues(&e, None).unwrap(), 210);
    assert!(restored_claims_hold_the_event(&holding(5), &e, None).unwrap());
    assert!(
        !restored_claims_hold_the_event(&holding(0), &e, None).unwrap(),
        "nothing left to pay them with"
    );
    e.totals.insurance_repaid = 100;
    e.totals.adl_repaid = 40;
    assert_eq!(
        restored_claim_dues(&e, None).unwrap(),
        70,
        "the lenders alone"
    );
    assert!(restored_claims_hold_the_event(&holding(5), &e, None).unwrap());
    e.totals.lender_loss_recovered = 70;
    assert_eq!(
        restored_claim_dues(&e, None).unwrap(),
        0,
        "everything paid back"
    );
    assert!(!restored_claims_hold_the_event(&holding(5), &e, None).unwrap());
    // Recovered for the event, what the trader still holds of the mint is
    // its surplus.
    e.totals.lender_loss_recovered = 0;
    let mut recovered = e.clone();
    recovered.record_recovered(mint).unwrap();
    assert!(!restored_claims_hold_the_event(&holding(5), &recovered, None).unwrap());
    // After a release the held claim carries every due.
    e.recovery_released = crate::state::RECOVERY_RELEASED_UNBACKED;
    assert_eq!(restored_claim_dues(&e, None).unwrap(), 0);
    assert!(!restored_claims_hold_the_event(&holding(5), &e, None).unwrap());
}

#[test]
fn a_lot_is_done_when_sold_out_raised_or_nothing_is_left_to_pay() {
    let mut l = lot(100, 10);
    assert!(!liquidation_lot_done(&l, 0, &dues(50, 0, 0), 50));
    assert!(liquidation_lot_done(&l, 0, &dues(50, 0, 0), 0), "loan repaid elsewhere");
    assert!(!liquidation_lot_done(&l, 0, &dues(0, 5, 5), 50), "fees left: the lot sells on");
    assert!(!liquidation_lot_done(&l, 0, &dues(0, 0, 5), 0), "the auction fee left");
    assert!(liquidation_lot_done(&l, 0, &dues(0, 0, 0), 50), "loss, loan and fees paid");
    assert!(!liquidation_lot_done(&l, 1, &dues(0, 0, 0), 0), "a loss left");
    l.proceeds_total = 100;
    assert!(liquidation_lot_done(&l, 1, &dues(50, 0, 0), 50));
    l.proceeds_total = 0;
    l.quantity_sold = 10;
    assert!(liquidation_lot_done(&l, 1, &dues(50, 0, 0), 50));
}

#[test]
fn ending_a_lot_waives_its_unpaid_fees_and_keeps_the_last_sale() {
    let mut e = event_with_lot();
    assert!(h_current(&e) == (e.snapshot.completed_ts > 9));
    e.snapshot.completed_ts = 10;
    assert!(h_current(&e));
    e.snapshot.completed_ts = 9;
    assert!(!h_current(&e), "completed in the same second as the last purchase");
    end_event_lot(&mut e, &Pubkey::new_from_array([1; 32]));
    assert!(e.lots.is_empty());
    assert_eq!(e.sale, EventSale { last_sale_ts: 9, ..EventSale::default() });
    e.sale.last_sale_ts = 0;
    assert!(h_current(&e), "no purchase yet");
}

#[test]
fn only_a_life_purchasable_throughout_is_evidence() {
    assert!(purchasable_throughout(100, 0, 0), "never paused");
    assert!(
        purchasable_throughout(100, 100, 100),
        "resumed as it opened"
    );
    assert!(
        !purchasable_throughout(100, 101, 0),
        "a pause lifted inside its life"
    );
    assert!(
        !purchasable_throughout(100, 0, 101),
        "Vega's global pause lifted inside its life"
    );
    assert!(
        purchasable_throughout(100, 50, 99),
        "both lifted before it opened"
    );
}

#[test]
fn unsold_lots_count_per_mint_in_a_row() {
    let (a, b) = (Pubkey::new_unique(), Pubkey::new_unique());
    assert_eq!(unsold_streak(Pubkey::default(), 0, &a).unwrap(), 1);
    assert_eq!(unsold_streak(a, 1, &a).unwrap(), 2);
    assert_eq!(unsold_streak(a, 2, &b).unwrap(), 1, "another mint starts over");
    assert!(unsold_streak(a, u8::MAX, &a).is_err(), "never wraps");
}

/// The close rule caps the lenders' part as the lot's rule does: at the
/// live line record when the caller read it, the event's figure otherwise.
#[test]
fn restored_claim_dues_cap_the_lenders_at_the_live_record() {
    let mut e = crate::instructions::auction::restore_recovered_collateral::tests::event_at(
        LiquidationStage::Sale,
    );
    e.totals.insurance_paid = 100;
    e.totals.lender_loss_recorded = 70;
    assert_eq!(
        restored_claim_dues(&e, None).unwrap(),
        170,
        "not read: the event's figure"
    );
    assert_eq!(restored_claim_dues(&e, Some(u64::MAX)).unwrap(), 170);
    assert_eq!(restored_claim_dues(&e, Some(70)).unwrap(), 170);
    assert_eq!(
        restored_claim_dues(&e, Some(30)).unwrap(),
        130,
        "the record shows less"
    );
    assert_eq!(restored_claim_dues(&e, Some(0)).unwrap(), 100, "no record");
    // The same figure the lot's target uses.
    for live in [0, 30, 70, 1_000] {
        assert_eq!(
            restored_claim_dues(&e, Some(live)).unwrap() - 100,
            lender_loss_repayment_due(&e, live)
        );
    }
}

/// `split_proceeds` at par, checked against the atom-for-atom oracle
/// `split_rest`, with the share-atom siblings cleared so the USD parts can
/// be compared with the literal splits above.
fn par_split(rest: u64, repayable: u64, s: &EventSale) -> Waterfall {
    let w = split_proceeds(rest, repayable, s, crate::math::share_ledger::PAR).unwrap();
    assert_eq!(w, split_rest(rest, repayable, s));
    Waterfall {
        liquidation_fee_atoms: 0,
        insurance_atoms: 0,
        adl_cover_atoms: 0,
        ..w
    }
}

const R105: u64 = 1_050_000_000;

/// At 1.05 the insurance fund's parts convert, the debt pool's stay atom for
/// atom: loan 100, liquidation fee 21 (20 atoms), auction fee 3, insurance
/// 42 (40 atoms), lenders 10, ADL 21 (20 atoms).
#[test]
fn the_waterfall_at_a_rate_pays_each_due_in_shares() {
    let s = EventSale {
        insurance_due: 42,
        lender_loss_due: 10,
        adl_due: 21,
        ..dues(100, 21, 3)
    };
    let w = split_proceeds(200, 100, &s, R105).unwrap();
    assert_eq!(
        (w.loan, w.liquidation_fee, w.liquidation_fee_atoms, w.auction_fee),
        (100, 21, 20, 3)
    );
    assert_eq!((w.insurance, w.insurance_atoms, w.lender_loss), (42, 40, 10));
    assert_eq!((w.adl_cover, w.adl_cover_atoms, w.surplus), (21, 20, 7));
    // The atoms that left and the surplus are the proceeds, exactly.
    assert_eq!(100 + 20 + 3 + 40 + 10 + 20 + w.surplus, 200);
    assert_eq!(w.atoms_to_others().unwrap(), 20 + 3 + 40 + 10 + 20);
}

/// Proceeds short of a due: the due is paid in part at the value of
/// its atoms rounded down; later dues get nothing; the rest stays owed.
#[test]
fn a_short_waterfall_pays_the_first_due_in_part() {
    let s = EventSale {
        insurance_due: 42,
        adl_due: 21,
        ..dues(0, 21, 0)
    };
    // 30 atoms: the fee takes 20 (21 USD), insurance gets 10 atoms = 10.5 →
    // 10 USD, the ADL cover nothing.
    let w = split_proceeds(30, 0, &s, R105).unwrap();
    assert_eq!((w.liquidation_fee, w.liquidation_fee_atoms), (21, 20));
    assert_eq!((w.insurance, w.insurance_atoms), (10, 10));
    assert_eq!((w.adl_cover, w.adl_cover_atoms, w.surplus), (0, 0, 0));
    // Below par (an Alarm read of 0.95) the same dues cost more atoms.
    let w = split_proceeds(30, 0, &s, 950_000_000).unwrap();
    assert_eq!((w.liquidation_fee, w.liquidation_fee_atoms), (21, 23));
    assert_eq!((w.insurance, w.insurance_atoms), (6, 7));
    // Nothing to pay with: nothing paid.
    assert_eq!(split_proceeds(0, 100, &s, R105).unwrap(), Waterfall::default());
}

proptest::proptest! {
    /// Whatever the rate, the parts and the surplus are the proceeds; no
    /// due is overpaid in USD; a part's USD is never worth more than its
    /// atoms; the debt pool's parts are atom for atom; at par the split is
    /// the atom waterfall.
    #[test]
    fn the_waterfall_conserves_the_proceeds(
        rest in 0u64..1_000_000_000_000,
        repayable in 0u64..1_000_000_000_000,
        d in proptest::array::uniform7(0u64..1_000_000_000_000),
        rate in 500_000_000u64..2_000_000_000,
    ) {
        let s = EventSale {
            loan_due: d[0],
            liquidation_fee_due: d[1],
            auction_fee_due: d[2],
            insurance_due: d[3],
            lender_loss_due: d[4],
            adl_due: d[5],
            ..EventSale::default()
        };
        let w = split_proceeds(rest, repayable, &s, rate).unwrap();
        let total = u128::from(w.loan) + u128::from(w.atoms_to_others().unwrap()) + u128::from(w.surplus);
        proptest::prop_assert_eq!(total, u128::from(rest));
        proptest::prop_assert!(w.loan <= d[0].min(repayable));
        proptest::prop_assert!(w.liquidation_fee <= d[1] && w.auction_fee <= d[2]);
        proptest::prop_assert!(w.insurance <= d[3] && w.lender_loss <= d[4] && w.adl_cover <= d[5]);
        let value = |a| crate::math::sale_shares::atoms_value(a, rate).unwrap();
        proptest::prop_assert!(w.liquidation_fee <= value(w.liquidation_fee_atoms));
        proptest::prop_assert!(w.insurance <= value(w.insurance_atoms));
        proptest::prop_assert!(w.adl_cover <= value(w.adl_cover_atoms));
        par_split(rest, repayable, &s);
    }
}
