use super::*;

#[test]
fn event_layout_pinned() {
    let e = LiquidationEvent {
        version: LIQUIDATION_EVENT_VERSION,
        bump: 1,
        trader_account: Pubkey::new_unique(),
        pool: Pubkey::new_unique(),
        policy_revision: 0,
        event_seq: 1,
        opened_slot: 0,
        opened_ts: 0,
        payer: Pubkey::new_unique(),
        stage: LiquidationStage::Closed,
        trigger: LiquidationTrigger::LoanHealth,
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
        markets: vec![EventMarket::default(); MAX_SNAPSHOT_MARKETS],
        lots: vec![EventLot::default(); MAX_EVENT_LOTS],
        totals: EventTotals::default(),
        snapshot: SnapshotData {
            markets: vec![Default::default(); MAX_SNAPSHOT_MARKETS],
            mints: vec![Default::default(); crate::state::health_snapshot::MAX_SNAPSHOT_MINTS],
            ..SnapshotData::default()
        },
        cover_outcome: COVER_SALE_REQUIRED,
        repaid_since_fill: true,
        sale: EventSale {
            loan_due: 1,
            liquidation_fee_due: 2,
            auction_fee_due: 3,
            last_sale_ts: 4,
            lot_expires_ts: 5,
            loan_locked: 6,
            auction_fee_locked: 7,
            lender_loss_due: 8,
            insurance_due: 9,
            adl_due: 10,
        },
        unsellable_mints: vec![
            Pubkey::new_unique();
            crate::state::health_snapshot::MAX_SNAPSHOT_MINTS
        ],
        recovered_mints: vec![
            Pubkey::new_unique();
            crate::state::health_snapshot::MAX_SNAPSHOT_MINTS
        ],
        recovered_value: 0,
        unsold_mint: Pubkey::default(),
        unsold_lots: 0,
        loss_adl_marks: vec![
            AdlMark::default();
            crate::state::liquidation_policy::MAX_POLICY_MARKETS
        ],
        hand_off: true,
        backing_records: 8,
        recovery_released: 2,
    };
    let mut data = Vec::new();
    e.try_serialize(&mut data).unwrap();
    assert_eq!(data.len(), LiquidationEvent::LEN);
    assert!(LiquidationEvent::LEN <= 10_240);
    // Pinned: the SDK's `LIQUIDATION_EVENT_LEN` and account table follow it.
    assert_eq!(LiquidationEvent::LEN, 10_239);
    assert_eq!(LIQUIDATION_EVENT_VERSION, 4);
}

#[test]
fn event_market_order_state_is_last_and_little_endian() {
    let m = EventMarket {
        order_id: 0x0102_0304_0506_0708,
        order_filled: u64::MAX - 1,
        ..EventMarket::default()
    };
    let data = m.try_to_vec().unwrap();
    assert_eq!(data.len(), EventMarket::LEN);
    assert_eq!(EventMarket::LEN, 133);
    assert_eq!(data[117..125], 0x0102_0304_0506_0708u64.to_le_bytes());
    assert_eq!(data[125..133], (u64::MAX - 1).to_le_bytes());
}

#[test]
fn enum_tags_are_append_only() {
    use LiquidationStage::*;
    for (i, s) in [Reduce, Repay, Sale, Insurance, LossAdl, LenderLoss, Closed]
        .iter()
        .enumerate()
    {
        assert_eq!(s.try_to_vec().unwrap(), vec![i as u8]);
    }
    assert_eq!(LiquidationTrigger::Margin.try_to_vec().unwrap(), vec![0]);
    assert_eq!(
        LiquidationTrigger::LoanHealth.try_to_vec().unwrap(),
        vec![1]
    );
    assert_eq!(NO_DEMAND_SLOT, 255);
}

#[test]
fn loss_adl_marks_one_per_market() {
    use crate::math::liquidation::AdlRank;
    let mut e = LiquidationEvent {
        loss_adl_marks: Vec::new(),
        ..event_for_marks()
    };
    let m = Pubkey::new_unique();
    let k = Pubkey::new_unique();
    assert_eq!(e.loss_adl_mark(&m, 1), None);
    e.set_loss_adl_mark(m, AdlRank { score: 9, trader_account: k }, 1).unwrap();
    e.set_loss_adl_mark(m, AdlRank { score: 7, trader_account: k }, 1).unwrap();
    assert_eq!(e.loss_adl_marks.len(), 1, "a market is listed once");
    assert_eq!(e.loss_adl_mark(&m, 1), Some(AdlRank { score: 7, trader_account: k }));
    assert_eq!(e.loss_adl_mark(&m, 2), None, "a new window starts afresh");
    for _ in 1..crate::state::liquidation_policy::MAX_POLICY_MARKETS {
        e.set_loss_adl_mark(Pubkey::new_unique(), AdlRank { score: 1, trader_account: k }, 1).unwrap();
    }
    assert!(e.set_loss_adl_mark(Pubkey::new_unique(), AdlRank { score: 1, trader_account: k }, 1).is_err());
    // An already listed market is still updated at capacity.
    e.set_loss_adl_mark(m, AdlRank { score: 1, trader_account: k }, 2).unwrap();
}

fn event_for_marks() -> LiquidationEvent {
    let mut data = vec![0u8; LiquidationEvent::LEN];
    data[..8].copy_from_slice(LiquidationEvent::DISCRIMINATOR);
    LiquidationEvent::try_deserialize(&mut data.as_slice()).unwrap()
}

#[test]
fn units_are_held_for_the_fund_only_with_no_loss_pending() {
    let mut t = EventTotals::default();
    assert!(!t.units_held_for_claims(0), "nothing paid");
    t.lender_loss_recorded = 5;
    t.cash_applied = 5;
    assert!(!t.units_held_for_claims(0), "neither the fund nor loss ADL");
    t.insurance_paid = 10;
    assert!(t.units_held_for_claims(0), "the fund paid, no loss pending");
    assert!(
        !t.units_held_for_claims(1),
        "a loss pending: a lot may sell for both"
    );
    assert_eq!(t.insurance_unrepaid(), 10);
    t.insurance_repaid = 10;
    assert_eq!(t.insurance_unrepaid(), 0);
    assert!(!t.units_held_for_claims(0), "the fund was paid back");
    t.loss_adl_taken = 4;
    assert!(t.units_held_for_claims(0), "loss ADL covered");
    assert!(!t.units_held_for_claims(7));
    t.adl_repaid = 3;
    assert_eq!(t.adl_unrepaid(), 1);
    assert!(t.units_held_for_claims(0), "part of the cover still unpaid");
    t.adl_repaid = 4;
    assert!(!t.units_held_for_claims(0));
}
