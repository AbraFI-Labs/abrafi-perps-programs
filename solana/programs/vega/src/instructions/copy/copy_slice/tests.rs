//! Pure parts of opening a slice and adding its makers. The instructions run
//! in `tests/settlement/copy_slice_open.rs`.
use super::*;
use crate::errors::CopyError;
use crate::instructions::settlement::auth::order::{
    MARGIN_ISOLATED, OTYPE_MARKET, OTYPE_STOP_LIMIT, TIF_FOK, TIF_IOC,
};
use crate::state::copy::{
    StrategyFillStatus, SLICE_ENTRY, SLICE_EXIT, STRATEGY_FILL_RESERVED, STRATEGY_FILL_VERSION,
};

/// $1 in price micro-units.
const USD: u64 = 1_000_000;
/// 1.0 base unit in base atoms.
const BASE: u64 = 1_000_000;
const LOT: u64 = 10_000;
const INDEX: u64 = 100_000 * USD;

fn code<T: std::fmt::Debug>(r: Result<T>) -> u32 {
    match r.expect_err("must refuse") {
        anchor_lang::error::Error::AnchorError(e) => e.error_code_number,
        other => panic!("unexpected {other:?}"),
    }
}

fn copy(e: CopyError) -> u32 {
    u32::from(e)
}

fn record(side: u8, before: i128, cumulative: u64, copied: u64, blocked: u64) -> StrategyFill {
    StrategyFill {
        version: STRATEGY_FILL_VERSION,
        vega_state: Pubkey::new_unique(),
        leader_trader_account: Pubkey::new_unique(),
        leader_order_digest: [9; 32],
        perp_market: Pubkey::new_unique(),
        market_index: 0,
        side,
        order_total: 10 * BASE,
        cumulative_filled: cumulative,
        copied_through: copied,
        run_position_before: before,
        run_equity_before: 7_000,
        run_notional: 123_456,
        run_first_ts: 1_000,
        run_first_slot: 77,
        fill_count: 3,
        maker_filled: cumulative,
        taker_filled: 0,
        first_slot: 70,
        last_slot: 80,
        status: StrategyFillStatus::Open,
        bump: 254,
        run_blocked_quantity: blocked,
        unrecorded_quantity: 0,
        first_prior_filled: 0,
        run_exit_held_quantity: 0,
        reserved: [0; STRATEGY_FILL_RESERVED],
        run_ordinal: 0,
    }
}

#[test]
fn run_snapshot_from_record() {
    // A buy run of 3 from a short of 1: the leader ends long 2.
    let s = run_snapshot(&record(SIDE_BUY, -(BASE as i128), 5 * BASE, 2 * BASE, 0)).unwrap();
    assert_eq!(
        s,
        RunSnapshot {
            side: SIDE_BUY,
            quantity: 3 * BASE,
            entry_quantity: 3 * BASE,
            exit_held_quantity: 0,
            before: -(BASE as i128),
            after: 2 * BASE as i128,
            equity: 7_000,
            notional: 123_456,
            signal_ts: 1_000,
            first_slot: 77,
        }
    );
    // A sell run moves the position down by the whole run, the blocked part
    // included; entries copy only the copyable part.
    let s = run_snapshot(&record(
        SIDE_SELL,
        4 * BASE as i128,
        6 * BASE,
        BASE,
        2 * BASE,
    ))
    .unwrap();
    assert_eq!((s.quantity, s.entry_quantity), (5 * BASE, 3 * BASE));
    assert_eq!((s.before, s.after), (4 * BASE as i128, -(BASE as i128)));
    // A run blocked whole still opens (exits mirror) with nothing to enter.
    let s = run_snapshot(&record(SIDE_BUY, 0, 2 * BASE, 0, 2 * BASE)).unwrap();
    assert_eq!(
        (s.quantity, s.entry_quantity, s.after),
        (2 * BASE, 0, 2 * BASE as i128)
    );
}

#[test]
fn run_snapshot_carries_the_held_part() {
    // A sell run of 5 with 2 blocked, 1 of them held in its exit part:
    // entries copy 3, and the held 1 is carried for exits; the position
    // still moves by 5.
    let mut r = record(SIDE_SELL, 4 * BASE as i128, 6 * BASE, BASE, 2 * BASE);
    r.run_exit_held_quantity = BASE;
    let s = run_snapshot(&r).unwrap();
    assert_eq!(
        (s.quantity, s.entry_quantity, s.exit_held_quantity),
        (5 * BASE, 3 * BASE, BASE)
    );
    assert_eq!((s.before, s.after), (4 * BASE as i128, -(BASE as i128)));
    // A run held whole.
    let mut r = record(SIDE_BUY, 0, 2 * BASE, 0, 2 * BASE);
    r.run_exit_held_quantity = 2 * BASE;
    let s = run_snapshot(&r).unwrap();
    assert_eq!(
        (s.quantity, s.entry_quantity, s.exit_held_quantity),
        (2 * BASE, 0, 2 * BASE)
    );
    // Never more than the run.
    r.run_exit_held_quantity = 3 * BASE;
    assert_eq!(run_snapshot(&r).unwrap().exit_held_quantity, 2 * BASE);
}

#[test]
fn an_empty_run_or_a_bad_side_is_refused() {
    assert_eq!(
        code(run_snapshot(&record(SIDE_BUY, 0, 4 * BASE, 4 * BASE, 0))),
        copy(CopyError::NoUncopiedFill)
    );
    assert_eq!(
        code(run_snapshot(&record(2, 0, 4 * BASE, 0, 0))),
        copy(CopyError::InvalidSide)
    );
    // A position at the edge of i128 cannot move past it.
    assert_eq!(
        code(run_snapshot(&record(SIDE_BUY, i128::MAX, 4 * BASE, 0, 0))),
        u32::from(crate::errors::VegaError::MathOverflow)
    );
}

#[test]
fn entries_allowed_by_signal_age() {
    // Off at 0, whatever the age.
    assert!(entries_allowed(0, 0, i64::MAX));
    // Five seconds: equal to the limit is allowed, one second over is not.
    assert!(entries_allowed(5_000, 1_000, 1_005));
    assert!(!entries_allowed(5_000, 1_000, 1_006));
    // One-second resolution: 5,999 ms allows five seconds only.
    assert!(entries_allowed(5_999, 1_000, 1_005));
    assert!(!entries_allowed(5_999, 1_000, 1_006));
    // A run stamped after the clock (no age) is fresh; an age past u64 ms
    // saturates and is stale.
    assert!(entries_allowed(1, 2_000, 1_000));
    assert!(!entries_allowed(u64::MAX - 1, i64::MIN, i64::MAX));
}

#[test]
fn entries_skip_takes_the_strategy_reason_before_the_signal_age() {
    assert_eq!(entries_skip(None, true), None);
    assert_eq!(entries_skip(None, false), Some(CopySkipReason::SignalAge));
    for r in [
        CopySkipReason::StrategyRoleKey,
        CopySkipReason::StrategyWindingDown,
        CopySkipReason::StrategyHeld,
        CopySkipReason::StrategyPaused,
    ] {
        assert_eq!(entries_skip(Some(r), true), Some(r));
        assert_eq!(entries_skip(Some(r), false), Some(r));
    }
    assert_eq!(skip_tag(None), SLICE_NO_SKIP);
    assert_eq!(
        skip_tag(Some(CopySkipReason::SignalAge)),
        CopySkipReason::SignalAge as u8
    );
    assert_ne!(CopySkipReason::BeforeSubscription as u8, SLICE_NO_SKIP);
}

fn resting(side: u8, price: u64) -> SignedOrder {
    SignedOrder {
        market: "BTC-PERP".into(),
        trader: Pubkey::new_unique(),
        account_index: 0,
        agent: Pubkey::new_unique(),
        side,
        otype: OTYPE_LIMIT,
        limit_price: price,
        trigger_price: 0,
        trigger_source: 0,
        trigger_direction: 0,
        trigger_max_age_secs: 0,
        size: BASE,
        tif: TIF_GTC,
        reduce_only: false,
        post_only: false,
        margin_mode: MARGIN_CROSS,
        leverage_bps: 0,
        initial_margin_bps: 0,
        client_order_id: 1,
        parent_order_id: 0,
        oco_group_id: 0,
        nonce: 1,
        expiry: 10,
    }
}

#[test]
fn only_resting_gtc_cross_limit_orders_qualify() {
    assert!(resting_shape(&resting(SIDE_BUY, INDEX)).is_ok());
    let mut cases: Vec<(&str, SignedOrder)> = vec![];
    for tif in [TIF_IOC, TIF_FOK] {
        let mut o = resting(SIDE_BUY, INDEX);
        o.tif = tif;
        cases.push(("not GTC", o));
    }
    let mut o = resting(SIDE_BUY, INDEX);
    o.margin_mode = MARGIN_ISOLATED;
    cases.push(("isolated", o));
    for otype in [OTYPE_MARKET, OTYPE_STOP_LIMIT] {
        let mut o = resting(SIDE_BUY, INDEX);
        o.otype = otype;
        cases.push(("not a plain limit", o));
    }
    for (label, o) in cases {
        assert_eq!(
            code(resting_shape(&o)),
            copy(CopyError::MakerOrder),
            "{label}"
        );
    }
}

#[test]
fn bbo_needs_a_buy_bid_and_a_sell_ask_inside_the_ceilings() {
    let bid = resting(SIDE_BUY, INDEX - 10 * USD);
    let ask = resting(SIDE_SELL, INDEX + 30 * USD);
    assert_eq!(bbo_mid(&bid, &ask, INDEX, 0, 0).unwrap(), INDEX + 10 * USD);
    // One-sided: both buys, both sells, or the two swapped.
    for (b, a) in [(&bid, &bid), (&ask, &ask), (&ask, &bid)] {
        assert_eq!(
            code(bbo_mid(b, a, INDEX, 0, 0)),
            copy(CopyError::BboInvalid)
        );
    }
    // Locked and crossed.
    let locked = resting(SIDE_SELL, INDEX - 10 * USD);
    let crossed = resting(SIDE_SELL, INDEX - 11 * USD);
    for a in [&locked, &crossed] {
        assert_eq!(
            code(bbo_mid(&bid, a, INDEX, 0, 0)),
            copy(CopyError::BboInvalid)
        );
    }
    // Spread 40 of 100,000 is 4 bps: 4 allowed, 3 too wide.
    assert!(bbo_mid(&bid, &ask, INDEX, 4, 0).is_ok());
    assert_eq!(
        code(bbo_mid(&bid, &ask, INDEX, 3, 0)),
        copy(CopyError::BboInvalid)
    );
    // Mid 100,010 is 1 bp from the index: 1 allowed; a mid 2 bps away is not.
    assert!(bbo_mid(&bid, &ask, INDEX, 0, 1).is_ok());
    let far = resting(SIDE_SELL, INDEX + 50 * USD);
    assert_eq!(
        code(bbo_mid(&bid, &far, INDEX, 0, 1)),
        copy(CopyError::SliceBand)
    );
}

fn maker(side: u8, price: u64) -> SignedOrder {
    resting(side, price)
}

#[test]
fn makers_take_the_side_opposite_the_excess_best_price_first() {
    let lot = LOT;
    let ask = maker(SIDE_SELL, INDEX + 100 * USD);
    // A buy excess takes asks, ascending.
    check_maker(Some(SIDE_BUY), &ask, 4 * LOT, BASE, lot, INDEX, 0, None).unwrap();
    check_maker(
        Some(SIDE_BUY),
        &ask,
        LOT,
        BASE,
        lot,
        INDEX,
        0,
        Some(INDEX + 100 * USD),
    )
    .unwrap();
    check_maker(Some(SIDE_BUY), &ask, LOT, BASE, lot, INDEX, 0, Some(INDEX)).unwrap();
    assert_eq!(
        code(check_maker(
            Some(SIDE_BUY),
            &ask,
            LOT,
            BASE,
            lot,
            INDEX,
            0,
            Some(INDEX + 101 * USD)
        )),
        copy(CopyError::MakerOrder),
        "an ask below the previous one is out of order"
    );
    // A sell excess takes bids, descending.
    let bid = maker(SIDE_BUY, INDEX - 100 * USD);
    check_maker(Some(SIDE_SELL), &bid, LOT, BASE, lot, INDEX, 0, Some(INDEX)).unwrap();
    assert_eq!(
        code(check_maker(
            Some(SIDE_SELL),
            &bid,
            LOT,
            BASE,
            lot,
            INDEX,
            0,
            Some(INDEX - 101 * USD)
        )),
        copy(CopyError::MakerOrder),
        "a bid above the previous one is out of order"
    );
    // The wrong side for the excess.
    assert_eq!(
        code(check_maker(
            Some(SIDE_SELL),
            &ask,
            LOT,
            BASE,
            lot,
            INDEX,
            0,
            None
        )),
        copy(CopyError::MakerOrder)
    );
    // No excess: no maker is wanted.
    assert_eq!(
        code(check_maker(None, &ask, LOT, BASE, lot, INDEX, 0, None)),
        copy(CopyError::DemandMismatch)
    );
}

#[test]
fn maker_reserves_are_whole_lots_within_the_order_remainder_and_the_band() {
    let ask = maker(SIDE_SELL, INDEX + 100 * USD);
    let reserve = |r: u64, remaining: u64| {
        check_maker(Some(SIDE_BUY), &ask, r, remaining, LOT, INDEX, 0, None)
    };
    for (r, remaining, label) in [
        (0, BASE, "zero"),
        (LOT + 1, BASE, "not a lot"),
        (LOT / 2, BASE, "below a lot"),
        (2 * LOT, LOT, "above the remainder"),
        (LOT, 0, "a filled order"),
    ] {
        assert_eq!(
            code(reserve(r, remaining)),
            copy(CopyError::MakerReserve),
            "{label}"
        );
    }
    reserve(LOT, LOT).unwrap();
    // 100 above 100,000 is 10 bps: a 10 bp band allows it, 9 does not.
    check_maker(Some(SIDE_BUY), &ask, LOT, BASE, LOT, INDEX, 10, None).unwrap();
    assert_eq!(
        code(check_maker(
            Some(SIDE_BUY),
            &ask,
            LOT,
            BASE,
            LOT,
            INDEX,
            9,
            None
        )),
        copy(CopyError::SliceBand)
    );
}

#[test]
fn sealing_refuses_an_excess_with_no_capacity() {
    let mut demand = [[0; 2]; 2];
    demand[usize::from(SIDE_BUY)][SLICE_ENTRY] = BASE;
    assert_eq!(
        code(sealed_plan(demand, None, &[], LOT)),
        copy(CopyError::DemandMismatch)
    );
    // With a maker reserving all of it, the slice prices at the maker.
    let p = sealed_plan(demand, None, &[(INDEX + USD, BASE)], LOT).unwrap();
    assert_eq!((p.slice_price, p.served), (INDEX + USD, [0, BASE]));
    // No demand at all seals an empty plan: the run is consumed, nobody copies.
    let p = sealed_plan([[0; 2]; 2], None, &[], LOT).unwrap();
    assert_eq!((p.excess_side, p.cross, p.slice_price), (None, 0, 0));
}

#[test]
fn every_group_is_four_accounts() {
    assert_eq!(ORDER_ACCOUNTS, 4);
    require_groups(&[4, 4, 4], 3, 12).unwrap();
    require_groups(&[], 0, 0).unwrap();
    for (groups, orders, remaining, label) in [
        (&[4u8, 4][..], 3, 8, "fewer groups than orders"),
        (&[4, 4, 4][..], 2, 12, "more groups than orders"),
        (&[4, 5][..], 2, 9, "a group of five"),
        (&[4, 4][..], 2, 9, "an extra account"),
        (&[4, 4][..], 2, 7, "a missing account"),
    ] {
        assert_eq!(
            code(require_groups(groups, orders, remaining)),
            copy(CopyError::SliceAccounts),
            "{label}"
        );
    }
}

#[test]
fn a_slice_without_entries_takes_no_entry_demand() {
    let mut demand = [[0; 2]; 2];
    demand[usize::from(SIDE_SELL)][SLICE_EXIT] = BASE;
    require_entry_demand(demand, false).unwrap();
    require_entry_demand(demand, true).unwrap();
    for side in [SIDE_BUY, SIDE_SELL] {
        let mut d = demand;
        d[usize::from(side)][SLICE_ENTRY] = LOT;
        require_entry_demand(d, true).unwrap();
        assert_eq!(
            code(require_entry_demand(d, false)),
            copy(CopyError::DemandMismatch)
        );
    }
}

#[test]
fn a_slice_without_mirrorable_exits_takes_no_exit_demand() {
    let mut demand = [[0; 2]; 2];
    demand[usize::from(SIDE_BUY)][SLICE_ENTRY] = BASE;
    require_exit_demand(demand, false).unwrap();
    require_exit_demand(demand, true).unwrap();
    for side in [SIDE_BUY, SIDE_SELL] {
        let mut d = demand;
        d[usize::from(side)][SLICE_EXIT] = LOT;
        require_exit_demand(d, true).unwrap();
        assert_eq!(
            code(require_exit_demand(d, false)),
            copy(CopyError::DemandMismatch)
        );
    }
}

#[test]
fn exits_are_open_unless_the_whole_exit_part_is_held() {
    // A sell run of 5 from a long of 4 (a flip): the exit part is 4.
    let mut r = record(SIDE_SELL, 4 * BASE as i128, 6 * BASE, BASE, 0);
    for (held, open) in [(0, true), (3 * BASE, true), (4 * BASE, false)] {
        r.run_exit_held_quantity = held;
        assert_eq!(
            exits_open(&run_snapshot(&r).unwrap()).unwrap(),
            open,
            "{held}"
        );
    }
    // A buy run of 2 from flat (only adds): open until all of it is held.
    let mut r = record(SIDE_BUY, 0, 2 * BASE, 0, 2 * BASE);
    r.run_exit_held_quantity = BASE;
    assert!(exits_open(&run_snapshot(&r).unwrap()).unwrap());
    r.run_exit_held_quantity = 2 * BASE;
    assert!(!exits_open(&run_snapshot(&r).unwrap()).unwrap());
}

#[test]
fn a_maker_better_than_the_named_best_order_is_refused() {
    let (bid, ask) = (INDEX - USD, INDEX + USD);
    // Asks at or above the best ask, bids at or below the best bid.
    require_not_better_than_bbo(SIDE_SELL, ask, Some((bid, ask))).unwrap();
    require_not_better_than_bbo(SIDE_SELL, ask + 1, Some((bid, ask))).unwrap();
    require_not_better_than_bbo(SIDE_BUY, bid, Some((bid, ask))).unwrap();
    require_not_better_than_bbo(SIDE_BUY, bid - 1, Some((bid, ask))).unwrap();
    for (side, price) in [(SIDE_SELL, ask - 1), (SIDE_BUY, bid + 1)] {
        assert_eq!(
            code(require_not_better_than_bbo(side, price, Some((bid, ask)))),
            copy(CopyError::BboInvalid)
        );
        // No crossing, no named best order to compare with.
        require_not_better_than_bbo(side, price, None).unwrap();
    }
}

/// `MakerIsLeader` compares wallets: any account of the leader's wallet is
/// refused as a maker, whatever its index; another wallet's account passes.
#[test]
fn maker_is_leader_compares_wallets() {
    use crate::state::TraderAccount;
    let account = |owner: Pubkey, account_index: u16| TraderAccount {
        owner,
        vega_state: Pubkey::new_from_array([3; 32]),
        bump: 0,
        account_index,
        copy_mandate: Pubkey::default(),
    };
    let leader = Pubkey::new_unique();
    for index in [0, 1, 9, u16::MAX] {
        assert_eq!(
            code(require_maker_not_leader(&account(leader, index), &leader)),
            copy(CopyError::MakerIsLeader),
            "leader wallet, index {index}"
        );
        require_maker_not_leader(&account(Pubkey::new_unique(), index), &leader).unwrap();
    }
}

#[test]
fn a_slice_closes_only_after_its_deadline_slot() {
    assert!(!closable(149, 150));
    assert!(!closable(150, 150), "the deadline slot still belongs to it");
    assert!(closable(151, 150));
    assert!(closable(u64::MAX, u64::MAX - 1));
    assert!(!closable(u64::MAX, u64::MAX));
}

// ── Booking the residual at close ──

/// One share atom (or one USD atom) in cash units.
const ATOM: u128 = crate::clearing::BASE_SCALE as u128;
const R105: u64 = 1_050_000_000;
const R106: u64 = 1_060_000_000;
const R095: u64 = 950_000_000;

fn ledger(open: u128, closed: u128, closed_shares: u128) -> FundingSettlementLedger {
    FundingSettlementLedger {
        version: 1,
        units: 1,
        epoch: 0,
        pool: Pubkey::default(),
        pending_gain_total: 0,
        pending_loss_total: 0,
        next_ticket: 1,
        head_ticket: 1,
        bump: 0,
        open_residual: open,
        closed_residual: closed,
        closed_residual_shares: closed_shares,
    }
}

fn no_claims() -> crate::math::share_ledger::PoolTotals {
    crate::math::share_ledger::PoolTotals::default()
}

/// The shares a residual of `usd` collects in one chunk at `rate`.
fn collected(usd: u128, rate: u64) -> i128 {
    crate::math::share_ledger::residual_collected(usd as i128, rate).unwrap()
}

/// At par the booking is today's: whole atoms of the candidate, the ledger
/// reduced by exactly those atoms, the sub-atom remainder kept closed with
/// its shares.
#[test]
fn close_booking_at_par_is_whole_atoms() {
    let par = crate::math::share_ledger::PAR;
    // A closed 1.5 atoms and this slice's 2.25: 3 whole atoms booked.
    let l = ledger(10 * ATOM, 3 * ATOM / 2, 3 * ATOM / 2);
    let slice = 9 * ATOM / 4;
    let b = close_booking(
        100,
        0,
        no_claims(),
        &l,
        slice,
        collected(slice, par),
        Some(par),
    )
    .unwrap();
    assert_eq!(
        b,
        CloseBooking {
            atoms: 3,
            usd: 3 * ATOM,
            released: 0,
            open: 7 * ATOM,
            closed: 3 * ATOM / 4,
            closed_shares: 3 * ATOM / 4,
            rate: par,
        }
    );
}

/// Collected and closed at 1.05: the booked atoms are the candidate's shares
/// rounded down, and the ledger falls by their USD value rounded down, never
/// by the atoms. The collected shares were rounded down at the chunk, so
/// the remainder they cover is one cash unit short: that unit is released.
#[test]
fn close_booking_at_a_rate_reduces_by_the_value_booked() {
    // Candidate 4 USD atoms → 3.809523 share atoms collected → 3 booked,
    // worth 3.15.
    let l = ledger(5 * ATOM, 0, 0);
    let s = collected(4 * ATOM, R105);
    assert_eq!(s, 3_809_523);
    let b = close_booking(100, 0, no_claims(), &l, 4 * ATOM, s, Some(R105)).unwrap();
    assert_eq!((b.atoms, b.usd), (3, 3_150_000));
    // 0.809523 shares cover floor(0.849999.15) of the 0.85 left.
    assert_eq!(
        (b.closed, b.closed_shares, b.released),
        (849_999, 809_523, 1)
    );
    assert_eq!(b.open, 5 * ATOM - b.usd - b.released);
    assert_eq!(b.rate, R105);
    // Collected and closed at 0.95: 4.210526 shares, 4 booked worth 3.8.
    let s = collected(4 * ATOM, R095);
    let b = close_booking(100, 0, no_claims(), &l, 4 * ATOM, s, Some(R095)).unwrap();
    assert_eq!((b.atoms, b.usd), (4, 3_800_000));
    assert_eq!(
        (b.closed, b.closed_shares, b.released),
        (199_999, 210_526, 1)
    );
}

/// Collected at 1.05, closed at 0.95: the candidate is worth 4.21 shares
/// but only 3.81 were collected, so 3 atoms are booked (not 4) and the USD
/// the remaining 0.81 shares do not cover is released, not held.
#[test]
fn close_booking_after_a_rate_fall_books_at_most_the_collected_shares() {
    let l = ledger(5 * ATOM, 0, 0);
    let s = collected(4 * ATOM, R105);
    let b = close_booking(100, 0, no_claims(), &l, 4 * ATOM, s, Some(R095)).unwrap();
    assert_eq!(
        b,
        CloseBooking {
            atoms: 3,
            usd: 2_850_000,
            released: 380_954,
            open: 5 * ATOM - 2_850_000 - 380_954,
            closed: 769_046,
            closed_shares: 809_523,
            rate: R095,
        }
    );
    // The USD rule would have booked 4 atoms.
    assert_eq!(
        close_booking(
            100,
            0,
            no_claims(),
            &l,
            4 * ATOM,
            100 * ATOM as i128,
            Some(R095)
        )
        .unwrap()
        .atoms,
        4
    );
}

/// Collected at 1.05, closed at 1.06: the candidate's shares (3.77) are
/// fewer than those collected (3.81); the booking is the USD rule's and the
/// surplus shares are not kept (they stay free).
#[test]
fn close_booking_after_a_rate_rise_leaves_the_surplus_free() {
    let l = ledger(5 * ATOM, 0, 0);
    let s = collected(4 * ATOM, R105);
    let b = close_booking(100, 0, no_claims(), &l, 4 * ATOM, s, Some(R106)).unwrap();
    assert_eq!(
        b,
        CloseBooking {
            atoms: 3,
            usd: 3_180_000,
            released: 0,
            open: 5 * ATOM - 3_180_000,
            closed: 820_000,
            closed_shares: 773_585,
            rate: R106,
        }
    );
}

/// A short custody slack bounds the booking; the rest stays closed with the
/// shares that cover it.
#[test]
fn close_booking_within_the_slack() {
    let l = ledger(10 * ATOM, 0, 0);
    let s = collected(10 * ATOM, R105);
    let b = close_booking(2, 0, no_claims(), &l, 10 * ATOM, s, Some(R105)).unwrap();
    assert_eq!((b.atoms, b.usd), (2, 2_100_000));
    assert_eq!(
        (b.closed, b.closed_shares, b.released),
        (7_899_999, 7_523_809, 1)
    );
    assert_eq!(b.open, 10 * ATOM - b.usd - b.released);
}

/// The closed residual's own shares cap what a later close books of it.
#[test]
fn close_booking_caps_the_closed_residual_by_its_shares() {
    // 4 USD atoms closed in Alarm with 2.5 shares collected.
    let l = ledger(4 * ATOM, 4 * ATOM, 5 * ATOM / 2);
    let b = close_booking(100, 0, no_claims(), &l, 0, 0, Some(R105)).unwrap();
    assert_eq!((b.atoms, b.usd), (2, 2_100_000));
    // 0.5 shares left cover 0.525 of the 1.9 left; the rest is released.
    assert_eq!(
        (b.closed, b.closed_shares, b.released),
        (525_000, 500_000, 1_375_000)
    );
    assert_eq!(b.open, b.closed);
}

/// A slice whose chunks collected no share (rounding, or a fall between its
/// chunks) books nothing; its residual is released at a Valid close.
#[test]
fn close_booking_with_nothing_collected_releases_the_residual() {
    let l = ledger(5 * ATOM, 0, 0);
    for s in [0, -5] {
        let b = close_booking(100, 0, no_claims(), &l, 4 * ATOM, s, Some(R105)).unwrap();
        assert_eq!((b.atoms, b.usd, b.closed, b.closed_shares), (0, 0, 0, 0));
        assert_eq!((b.released, b.open), (4 * ATOM, ATOM));
    }
}

/// Without a Valid reading a close books and releases nothing: the
/// candidate becomes closed residual with its shares, still held, and the
/// open residual is unchanged.
#[test]
fn close_booking_without_a_rate_books_nothing() {
    let l = ledger(9 * ATOM, 2 * ATOM, 1_900_000);
    let b = close_booking(100, 0, no_claims(), &l, 4 * ATOM, 3_000_000, None).unwrap();
    assert_eq!(
        b,
        CloseBooking {
            atoms: 0,
            usd: 0,
            released: 0,
            open: 9 * ATOM,
            closed: 6 * ATOM,
            closed_shares: 4_900_000,
            rate: 0,
        }
    );
    // A negative collected total adds nothing.
    let b = close_booking(100, 0, no_claims(), &l, 4 * ATOM, -3, None).unwrap();
    assert_eq!(b.closed_shares, 1_900_000);
}

/// A candidate larger than the open residual is a corrupted ledger, refused
/// with or without a rate.
#[test]
fn close_booking_refuses_a_candidate_above_the_open_residual() {
    let l = ledger(3 * ATOM, 2 * ATOM, 2 * ATOM);
    for rate in [Some(R105), None] {
        assert_eq!(
            code(close_booking(
                100,
                0,
                no_claims(),
                &l,
                2 * ATOM,
                2 * ATOM as i128,
                rate
            )),
            u32::from(VegaError::MathOverflow)
        );
    }
}

/// A slice that settled nothing (residual 0) and an empty closed residual
/// book nothing at any reading.
#[test]
fn an_empty_close_books_nothing() {
    let l = ledger(0, 0, 0);
    for rate in [Some(R105), Some(crate::math::share_ledger::PAR), None] {
        let b = close_booking(100, 0, no_claims(), &l, 0, 0, rate).unwrap();
        assert_eq!(
            b,
            CloseBooking {
                rate: rate.unwrap_or(0),
                ..CloseBooking::default()
            }
        );
    }
}

proptest::proptest! {
    /// Whatever the rates of collection and close and the custody: the
    /// atoms booked are at most the shares collected and the USD rule's
    /// atoms; booked, released and kept USD add up to the candidate; the
    /// kept shares are within what was left and cover the kept USD.
    #[test]
    fn close_books_at_most_the_collected_shares(
        closed in 0u128..1_000_000_000_000_000_000,
        slice in 0u128..1_000_000_000_000_000_000,
        other in 0u128..1_000_000_000_000_000,
        closed_shares in 0u128..2_000_000_000_000_000_000,
        slice_shares in -1_000_000_000_000_000i128..2_000_000_000_000_000_000,
        mirror in 0u64..10_000_000_000_000,
        rate in 500_000_000u64..2_000_000_000,
    ) {
        use crate::math::settlement_rate as r;
        let open = closed + slice + other;
        let l = ledger(open, closed, closed_shares);
        let b = close_booking(mirror, 0, no_claims(), &l, slice, slice_shares, Some(rate)).unwrap();
        let collected = closed_shares + slice_shares.max(0).unsigned_abs();
        let usd_rule = crate::state::residual_bookable(mirror, 0, no_claims(), &l, slice, rate).unwrap();
        proptest::prop_assert!(u128::from(b.atoms) * ATOM <= collected);
        proptest::prop_assert!(b.atoms <= usd_rule);
        proptest::prop_assert_eq!(b.usd + b.released + b.closed, closed + slice);
        proptest::prop_assert_eq!(b.open, open - b.usd - b.released);
        proptest::prop_assert!(b.closed_shares <= collected - u128::from(b.atoms) * ATOM);
        proptest::prop_assert!(r::shares_to_usd_floor(b.closed_shares, rate).unwrap() >= b.closed);
        // Nothing is released while the collected shares cover the candidate.
        if r::shares_to_usd_floor(collected, rate).unwrap() >= closed + slice {
            proptest::prop_assert!(b.released <= 1);
        }
        let none = close_booking(mirror, 0, no_claims(), &l, slice, slice_shares, None).unwrap();
        proptest::prop_assert_eq!((none.atoms, none.released, none.open, none.closed), (0, 0, open, closed + slice));
    }
}

/// A run is exit-only when no follower could mirror an entry of it: a
/// decrease or a close always; an open or an increase only when every fill
/// is blocked; a flip when the blocked fills cover its entry part `|after|`.
/// Read from the record's run, as the open reads it, and from the stored
/// fields, as the add reads them.
#[test]
fn exit_only_runs_by_intent_and_blocked_fills() {
    let q = BASE;
    // (label, side, before, blocked, exit-only)
    let cases: [(&str, u8, i128, u64, bool); 13] = [
        ("open", SIDE_BUY, 0, 0, false),
        ("open, part blocked", SIDE_BUY, 0, q / 2, false),
        ("open, one lot left", SIDE_BUY, 0, q - LOT, false),
        ("open, all blocked", SIDE_BUY, 0, q, true),
        ("increase", SIDE_SELL, -(q as i128), 0, false),
        ("increase, all blocked", SIDE_SELL, -(q as i128), q, true),
        ("decrease", SIDE_BUY, -2 * q as i128, 0, true),
        (
            "decrease, part blocked",
            SIDE_BUY,
            -2 * q as i128,
            q / 2,
            true,
        ),
        ("close", SIDE_SELL, q as i128, 0, true),
        ("flip", SIDE_BUY, -(q as i128) / 2, 0, false),
        (
            "flip, entry part blocked but one lot",
            SIDE_BUY,
            -(q as i128) / 2,
            q / 2 - LOT,
            false,
        ),
        (
            "flip, entry part blocked",
            SIDE_BUY,
            -(q as i128) / 2,
            q / 2,
            true,
        ),
        (
            "flip, more than the entry part blocked",
            SIDE_BUY,
            -(q as i128) / 2,
            q,
            true,
        ),
    ];
    for (label, side, before, blocked, want) in cases {
        let run = run_snapshot(&record(side, before, q, 0, blocked)).unwrap();
        assert_eq!(run_exit_only(&run).unwrap(), want, "{label}");
        assert_eq!(
            exit_only(run.before, run.after, run.quantity, run.entry_quantity).unwrap(),
            want,
            "{label}: stored fields"
        );
    }
    // An unchanged position is no run.
    assert_eq!(
        code(exit_only(5, 5, 0, 0)),
        u32::from(CopyError::NoPositionChange)
    );
}

fn reading(state: Option<settlement_rate::guard::RateState>) -> RateRead {
    use settlement_rate::guard::{Broken, RateState, Reading};
    RateRead {
        reading: match state {
            Some(state) => Ok(Reading {
                read: 950_000_000,
                anchor: 1_000_000_000,
                floor: 990_000_000,
                rate: if state == RateState::Valid {
                    1_000_000_000
                } else {
                    950_000_000
                },
                state,
            }),
            None => Err(Broken::NoBalance),
        },
        anchor: 1_000_000_000,
        blocks: Default::default(),
    }
}

fn rate_code<T: std::fmt::Debug>(r: Result<T>) -> core::result::Result<T, u32> {
    r.map_err(|e| match e {
        anchor_lang::error::Error::AnchorError(e) => e.error_code_number,
        other => panic!("unexpected {other:?}"),
    })
}

/// The reading a slice takes makers at: a slice that copies no entry at
/// Valid or Alarm (nothing converts; its chunks then run by their legs), a
/// slice that copies entries only at Valid; Broken refuses both.
#[test]
fn open_reading_by_run_and_reading() {
    use settlement_rate::guard::RateState;
    let alarm = u32::from(crate::errors::SettlementRateError::SettlementRateAlarm);
    let broken = u32::from(crate::errors::SettlementRateError::SettlementRateUnavailable);
    for (exit, want) in [
        (true, [Ok(()), Ok(()), Err(broken)]),
        (false, [Ok(()), Err(alarm), Err(broken)]),
    ] {
        for (state, want) in [Some(RateState::Valid), Some(RateState::Alarm), None]
            .into_iter()
            .zip(want)
        {
            let got = rate_code(open_reading(&reading(state), exit));
            assert_eq!(got, want, "no entry {exit} at {state:?}");
        }
    }
}

/// What an Alarm adds to the entries skip of a slice being opened: nothing
/// at Valid, for an exit-only run or when entries are already off; a flip
/// with a copyable entry part opens with entries off (`RateAlarm`); an open
/// or increase with a copyable entry part is refused (8001). Broken refuses
/// every run (8000).
#[test]
fn alarm_entry_skip_by_run_and_reading() {
    use crate::math::copy::Intent;
    use settlement_rate::guard::RateState::{Alarm, Valid};
    let alarm = u32::from(crate::errors::SettlementRateError::SettlementRateAlarm);
    let broken = u32::from(crate::errors::SettlementRateError::SettlementRateUnavailable);
    let stale = Some(CopySkipReason::SignalAge);
    let missed = Some(CopySkipReason::RateAlarm);
    // (label, exit-only, skip, intent, [Valid, Alarm, Broken])
    let cases = [
        (
            "close",
            true,
            None,
            Intent::Close,
            [Ok(None), Ok(None), Err(broken)],
        ),
        (
            "blocked open",
            true,
            None,
            Intent::Open,
            [Ok(None), Ok(None), Err(broken)],
        ),
        (
            "stale open",
            false,
            stale,
            Intent::Open,
            [Ok(None), Ok(None), Err(broken)],
        ),
        (
            "stale flip",
            false,
            stale,
            Intent::Flip,
            [Ok(None), Ok(None), Err(broken)],
        ),
        (
            "flip",
            false,
            None,
            Intent::Flip,
            [Ok(None), Ok(missed), Err(broken)],
        ),
        (
            "open",
            false,
            None,
            Intent::Open,
            [Ok(None), Err(alarm), Err(broken)],
        ),
        (
            "increase",
            false,
            None,
            Intent::Increase,
            [Ok(None), Err(alarm), Err(broken)],
        ),
    ];
    for (label, exit, skip, intent, want) in cases {
        for (state, want) in [Some(Valid), Some(Alarm), None].into_iter().zip(want) {
            let got = rate_code(alarm_entry_skip(&reading(state), exit, skip, intent, false));
            assert_eq!(got, want, "{label} at {state:?}");
            // A run holding others back opens in Alarm with entries forced
            // off; nothing else changes.
            let held = if matches!(state, Some(Alarm)) && want.is_err() {
                Ok(missed)
            } else {
                want
            };
            let got = rate_code(alarm_entry_skip(&reading(state), exit, skip, intent, true));
            assert_eq!(got, held, "{label} holding runs back at {state:?}");
        }
    }
}

/// The next run lets an Alarm open drop entries only when it opens in Alarm
/// on its own: exit-only, a flip, or entries already off. An open or
/// increase with entries on would itself wait for Valid, so the run ahead
/// of it waits too. Agrees with `alarm_entry_skip` at Alarm with nothing
/// behind the run, for every intent and skip.
#[test]
fn the_next_run_opens_in_alarm_only_without_a_copyable_entry() {
    use crate::math::copy::Intent;
    use settlement_rate::guard::RateState::Alarm;
    let stale = Some(CopySkipReason::SignalAge);
    let paused = Some(CopySkipReason::StrategyPaused);
    // (label, exit-only, skip, intent, opens)
    let cases = [
        ("close", true, None, Intent::Close, true),
        ("decrease", true, None, Intent::Decrease, true),
        ("flip", false, None, Intent::Flip, true),
        ("increase", false, None, Intent::Increase, false),
        ("open", false, None, Intent::Open, false),
        ("stale increase", false, stale, Intent::Increase, true),
        ("paused open", false, paused, Intent::Open, true),
        ("blocked increase", true, None, Intent::Increase, true),
    ];
    for (label, exit, skip, intent, opens) in cases {
        assert_eq!(opens_in_alarm(exit, skip, intent), opens, "{label}");
        let alone = alarm_entry_skip(&reading(Some(Alarm)), exit, skip, intent, false);
        assert_eq!(alone.is_ok(), opens, "{label}: agrees with alarm_entry_skip");
    }
}

/// The records of the market's next runs follow the groups: none up to
/// `MAX_NEXT_RUNS`; one more is `SliceAccounts`, as is a missing group
/// account.
#[test]
fn next_runs_follow_the_groups_up_to_the_cap() {
    let accounts: Vec<u8> = (0..20).collect();
    for extra in 0..=MAX_NEXT_RUNS {
        let all = &accounts[..8 + extra];
        let (groups, chain) = split_next_runs(&[4, 4], 2, all).unwrap();
        assert_eq!((groups.len(), chain.len()), (8, extra));
        assert_eq!(chain.first().copied(), (extra > 0).then_some(8));
    }
    assert_eq!(
        code(split_next_runs(&[4, 4], 2, &accounts[..8 + MAX_NEXT_RUNS + 1])),
        copy(CopyError::SliceAccounts)
    );
    assert_eq!(code(split_next_runs(&[4, 4], 2, &accounts[..7])), copy(CopyError::SliceAccounts));
    let (groups, chain) = split_next_runs::<u8>(&[], 0, &[]).unwrap();
    assert!(groups.is_empty() && chain.is_empty());
}
