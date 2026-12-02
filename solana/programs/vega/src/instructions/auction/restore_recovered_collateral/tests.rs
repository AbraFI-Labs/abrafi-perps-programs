use super::*;
use crate::state::{EventSale, LiquidationEvent};

pub(crate) fn event_at(stage: LiquidationStage) -> LiquidationEvent {
    LiquidationEvent {
        version: 1,
        bump: 0,
        trader_account: Pubkey::default(),
        pool: Pubkey::default(),
        policy_revision: 0,
        event_seq: 1,
        opened_slot: 0,
        opened_ts: 0,
        payer: Pubkey::default(),
        stage,
        trigger: Default::default(),
        last_fill_slot: 0,
        last_cover_slot: 0,
        last_progress_ts: 5,
        target: 0,
        pending_loss: 0,
        insurance_balance: 0,
        loan_value: 0,
        borrow_limit: 0,
        budget: 0,
        spent: 0,
        reserved_past_bankruptcy: 0,
        markets: vec![],
        lots: vec![],
        totals: Default::default(),
        snapshot: Default::default(),
        cover_outcome: 0,
        repaid_since_fill: false,
        sale: EventSale {
            last_sale_ts: 3,
            ..EventSale::default()
        },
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
fn only_stages_from_sale_on_hold_recovered_collateral() {
    use LiquidationStage::*;
    for s in [Sale, Insurance, LossAdl, LenderLoss] {
        assert!(restorable_stage(s), "{s:?}");
    }
    for s in [Reduce, Repay, Closed] {
        assert!(!restorable_stage(s), "{s:?}");
    }
}

#[test]
fn a_restore_takes_the_records_value_and_the_mint_off_the_event() {
    let (a, b) = (Pubkey::new_unique(), Pubkey::new_unique());
    let mut e = event_at(LiquidationStage::LenderLoss);
    e.recovered_mints = vec![a, b];
    e.unsellable_mints = vec![b, a];
    e.recovered_value = 700;
    e.backing_records = 2;
    e.unsold_mint = a;
    e.unsold_lots = 3;
    restore_on_event(&mut e, &a, 300, true, 99).unwrap();
    assert_eq!((e.recovered_value, e.backing_records), (400, 1));
    assert_eq!(
        (e.recovered_mints.clone(), e.unsellable_mints.clone()),
        (vec![b], vec![b])
    );
    assert_eq!(e.unsold_lots, 0, "the streak of the restored mint ends");
    assert_eq!(e.stage, LiquidationStage::Sale);
    assert_eq!((e.sale.last_sale_ts, e.last_progress_ts), (99, 99));
    // Another mint's streak is kept; owing nothing, the stage stays.
    let mut e = event_at(LiquidationStage::Insurance);
    e.recovered_value = 10;
    e.backing_records = 1;
    e.unsold_mint = b;
    e.unsold_lots = 2;
    restore_on_event(&mut e, &a, 10, false, 1).unwrap();
    assert_eq!((e.unsold_mint, e.unsold_lots, e.recovered_value), (b, 2, 0));
    assert_eq!(
        (e.stage, e.backing_records),
        (LiquidationStage::Insurance, 0)
    );
    // A record valued above what the event holds, or a restore with no
    // backing record counted, is a books error, refused.
    let mut e = event_at(LiquidationStage::Insurance);
    e.recovered_value = 9;
    e.backing_records = 1;
    assert!(restore_on_event(&mut e, &a, 10, true, 1).is_err());
    let mut e = event_at(LiquidationStage::Insurance);
    e.recovered_value = 10;
    assert!(restore_on_event(&mut e, &a, 10, true, 1).is_err());
}
