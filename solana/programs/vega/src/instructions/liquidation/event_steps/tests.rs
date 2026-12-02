use super::*;
use crate::state::{funding::FundingCash, EventMarket, EventTotals, SnapshotMarket};

fn cash(cash: i128, carry: i128) -> FundingCash {
    let mut c: FundingCash = bytemuck_free_default();
    c.usd_cash = cash;
    c.carry = carry;
    c
}

fn bytemuck_free_default() -> FundingCash {
    FundingCash::try_deserialize_unchecked(&mut vec![0u8; 8 + 2048].as_slice()).unwrap()
}

#[test]
fn pending_loss_is_whole_atoms_rounded_up() {
    use crate::instructions::liquidation::rate_paths::pending_loss_atoms;
    let par = crate::math::share_ledger::PAR;
    let mut held = cash(0, 0);
    held.shares = 5;
    assert_eq!(pending_loss_atoms(&held, par).unwrap(), 0);
    assert_eq!(pending_loss_atoms(&cash(0, 0), par).unwrap(), 0);
    // One exact unit of loss is one atom.
    assert_eq!(pending_loss_atoms(&cash(0, -1), par).unwrap(), 1);
    assert_eq!(pending_loss_atoms(&cash(-1_000_000, 0), par).unwrap(), 1);
    assert_eq!(pending_loss_atoms(&cash(-1_000_001, 0), par).unwrap(), 2);
}

fn flat_event() -> LiquidationEvent {
    LiquidationEvent {
        version: 0,
        bump: 0,
        trader_account: Pubkey::default(),
        pool: Pubkey::default(),
        policy_revision: 0,
        event_seq: 1,
        opened_slot: 0,
        opened_ts: 0,
        payer: Pubkey::default(),
        stage: Default::default(),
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
        markets: vec![EventMarket::default()],
        lots: vec![],
        totals: Default::default(),
        snapshot: Default::default(),
        cover_outcome: 0,
        repaid_since_fill: false,
        sale: crate::state::EventSale::default(),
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
fn flat_means_every_listed_leg_closed() {
    let mut e = flat_event();
    assert!(snapshot_flat(&e));
    e.snapshot.markets.push(SnapshotMarket {
        quantity: -3,
        ..Default::default()
    });
    assert!(!snapshot_flat(&e));
    // Nothing counted: no accounts expected, none removed.
    assert_eq!(remove_all_demand(&mut e, &[], 0).unwrap(), 0);
}

#[test]
fn the_uncollected_fee_is_counted_in_exact_units() {
    let mut t = EventTotals::default();
    assert_eq!(uncollected_fee_exact(&t).unwrap(), 0);
    // One atom is 10^6 cash units, 10^12 exact units.
    t.fees_accrued = 1;
    assert_eq!(uncollected_fee_exact(&t).unwrap(), 1_000_000_000_000);
    t.fees_accrued = 7_000_000;
    assert_eq!(
        uncollected_fee_exact(&t).unwrap(),
        7_000_000 * 1_000_000_000_000
    );
    t.fees_accrued = u64::MAX;
    assert_eq!(
        uncollected_fee_exact(&t).unwrap(),
        i128::from(u64::MAX) * 1_000_000_000_000
    );
}

#[test]
fn snapshot_debt_charges_the_interest_bound_rounded_up() {
    let mut e = flat_event();
    e.snapshot.debt = 4_000_000_000;
    e.snapshot.accrual_ts = 100;
    assert_eq!(snapshot_debt_now(&e, 100).unwrap(), 4_000_000_000);
    let later = snapshot_debt_now(&e, 101).unwrap();
    assert!(later > 4_000_000_000, "one second of interest, rounded up");
    // The reservation's fee accrues too.
    e.snapshot.reserved = 1_000;
    assert!(snapshot_debt_now(&e, 101).unwrap() >= later);
    // A clock behind the accrual time charges nothing extra.
    assert_eq!(snapshot_debt_now(&e, 99).unwrap(), 4_000_000_000);
}

mod repay {
    use super::super::*;
    use crate::state::config::{COLLATERAL_RECOGNITION_LINE_CAPPED, COLLATERAL_RECOGNITION_OFF};
    use crate::state::{SnapshotData, SnapshotMarket};

    const ATOM: i128 = 1_000_000_000_000;

    fn open_leg(upnl: i128) -> SnapshotMarket {
        SnapshotMarket { cross: true, quantity: -1, upnl, ..SnapshotMarket::default() }
    }

    fn read<'a>(d: &'a SnapshotData, cash_atoms: i128, debt: u64) -> RepayRead<'a> {
        RepayRead {
            snapshot: d,
            equity: 0,
            target: 0,
            cash: cash_atoms * ATOM,
            locked: 0,
            debt,
            recognition: COLLATERAL_RECOGNITION_OFF,
        }
    }

    #[test]
    fn flat_pays_the_debt_from_cash_and_keeps_nothing() {
        let d = SnapshotData::default();
        let q = quote_repay(&read(&d, 70, 50)).unwrap();
        assert_eq!((q.pay, q.repayable, q.kept), (50, 70, 0));
        // Debt above the cash: all the cash.
        assert_eq!(quote_repay(&read(&d, 70, 500)).unwrap().pay, 70);
    }

    #[test]
    fn nothing_to_repay_without_debt_or_positive_cash() {
        let d = SnapshotData::default();
        assert_eq!(quote_repay(&read(&d, 70, 0)).unwrap().pay, 0);
        assert_eq!(quote_repay(&read(&d, 0, 50)).unwrap().pay, 0);
        assert_eq!(quote_repay(&read(&d, -10, 50)).unwrap().pay, 0, "a pending loss pays nothing");
    }

    #[test]
    fn open_positions_keep_the_unrealized_loss_and_the_target() {
        let d = SnapshotData { markets: vec![open_leg(-30 * ATOM)], ..SnapshotData::default() };
        let mut r = read(&d, 0, 500);
        r.target = 20 * ATOM as u128;
        // Kept = 30 + 20 = 50 atoms.
        for (cash, pay) in [(49, 0), (50, 0), (51, 1), (80, 30)] {
            r.cash = cash * ATOM;
            let q = quote_repay(&r).unwrap();
            assert_eq!((q.pay, q.kept), (pay, 50), "cash {cash}");
        }
        // One exact unit below a whole spare atom does not pay it.
        r.cash = 51 * ATOM - 1;
        assert_eq!(quote_repay(&r).unwrap().pay, 0);
        // A profitable leg keeps only the target.
        let gain = SnapshotData { markets: vec![open_leg(30 * ATOM)], ..SnapshotData::default() };
        let mut g = read(&gain, 25, 500);
        g.target = 20 * ATOM as u128;
        assert_eq!(quote_repay(&g).unwrap().pay, 5);
    }

    #[test]
    fn locked_proceeds_are_not_repayable() {
        let d = SnapshotData::default();
        let mut r = read(&d, 70, 500);
        r.locked = 60;
        assert_eq!(quote_repay(&r).unwrap().pay, 10);
        r.locked = 70;
        assert_eq!(quote_repay(&r).unwrap().pay, 0);
    }

    #[test]
    fn line_capped_recognition_stops_at_the_target() {
        // Counted collateral H = 40 atoms, debt 50: deficit 10. Equity 25
        // atoms above a target of 0: headroom 10 + 25 = 35.
        let d = SnapshotData {
            collateral_counts: true,
            collateral_h: 40_000_000,
            ..SnapshotData::default()
        };
        let mut r = read(&d, 100, 50);
        r.recognition = COLLATERAL_RECOGNITION_LINE_CAPPED;
        r.equity = 25 * ATOM;
        let q = quote_repay(&r).unwrap();
        assert_eq!((q.pay, q.deficit, q.recognition), (35, 10, COLLATERAL_RECOGNITION_LINE_CAPPED));
        // Collateral not counted: repaying leaves equity unchanged, no cap.
        let off = SnapshotData { collateral_counts: false, ..d };
        let mut r = read(&off, 100, 50);
        r.recognition = COLLATERAL_RECOGNITION_LINE_CAPPED;
        let q = quote_repay(&r).unwrap();
        assert_eq!((q.pay, q.recognition), (50, COLLATERAL_RECOGNITION_OFF));
    }

    #[test]
    fn the_rebase_folds_now_and_takes_only_the_lost_recognition_from_equity() {
        let mut d = SnapshotData {
            equity: 5 * ATOM,
            debt: 50_000_000,
            cash_at: 100 * ATOM,
            recognized_collateral: 40_000_000,
            accrual_ts: 10,
            ..SnapshotData::default()
        };
        let totals = SnapshotCounters { quote_credit: 7, collateral_credit: 8, quote_debit: 9 };
        let off = RepayQuote { pay: 20, deficit: 50, recognition: COLLATERAL_RECOGNITION_OFF, ..RepayQuote::default() };
        rebase_after_repay(&mut d, 6 * ATOM, totals, 99, &off, 30, 25, 4).unwrap();
        assert_eq!(d.equity, 6 * ATOM, "recognition off: the gross equity now");
        assert_eq!((d.debt, d.principal, d.reserved), (30_000_000, 25, 4));
        assert_eq!(d.cash_at, 80 * ATOM);
        assert_eq!((d.quote_credit_at, d.collateral_credit_at, d.quote_debit_at, d.accrual_ts), (7, 8, 9, 99));
        // Line-capped: 20 paid, deficit 5: 15 atoms of recognition lost.
        let capped = RepayQuote { pay: 20, deficit: 5, recognition: COLLATERAL_RECOGNITION_LINE_CAPPED, ..RepayQuote::default() };
        rebase_after_repay(&mut d, 6 * ATOM, totals, 99, &capped, 10, 5, 4).unwrap();
        assert_eq!(d.equity, -9 * ATOM);
        assert_eq!(d.recognized_collateral, 25_000_000);
    }
}

#[test]
fn a_released_market_does_not_keep_the_account_from_being_flat() {
    let mut e = flat_event();
    let open = Pubkey::new_unique();
    let closed = Pubkey::new_unique();
    e.markets = vec![
        EventMarket {
            market: open,
            ..Default::default()
        },
        EventMarket {
            market: closed,
            ..Default::default()
        },
    ];
    e.snapshot.markets.push(SnapshotMarket {
        market: open,
        quantity: 5,
        ..Default::default()
    });
    e.snapshot.markets.push(SnapshotMarket {
        market: closed,
        quantity: 0,
        ..Default::default()
    });
    assert!(!snapshot_flat(&e), "an open, unreleased position");
    e.markets[0].released = true;
    assert!(snapshot_flat(&e), "flat in every market not released");
    // Releasing a market the position is not in changes nothing.
    e.markets[0].released = false;
    e.markets[1].released = true;
    assert!(!snapshot_flat(&e));
    assert!(
        !released_leg_open(&e),
        "the released market is the closed one"
    );
    // The released open leg counts as flat but is still open.
    e.markets[0].released = true;
    assert!(snapshot_flat(&e) && released_leg_open(&e));
    e.snapshot.markets[0].quantity = 0;
    assert!(!released_leg_open(&e), "closed since");
}
