use super::*;
use crate::state::{CLOSE_ORDER_LARGEST_NOTIONAL, CLOSE_ORDER_WORST_HEALTH};

fn leg(key: u8, mm: u128, upnl: i128, notional: u128) -> SnapshotMarket {
    SnapshotMarket {
        market: Pubkey::new_from_array([key; 32]),
        cross: true,
        quantity: 1,
        notional,
        mm_req: mm,
        upnl,
        ..SnapshotMarket::default()
    }
}

#[test]
fn close_order_worst_health_first() {
    // mm − upnl: a = 100 − (−50) = 150, b = 120 − 0 = 120.
    let a = leg(2, 100, -50, 10);
    let b = leg(1, 120, 0, 1_000);
    assert!(closes_before(CLOSE_ORDER_WORST_HEALTH, &a, &b).unwrap());
    assert!(!closes_before(CLOSE_ORDER_WORST_HEALTH, &b, &a).unwrap());
}

#[test]
fn close_order_largest_notional_first() {
    let a = leg(2, 100, -50, 10);
    let b = leg(1, 120, 0, 1_000);
    assert!(closes_before(CLOSE_ORDER_LARGEST_NOTIONAL, &b, &a).unwrap());
    assert!(!closes_before(CLOSE_ORDER_LARGEST_NOTIONAL, &a, &b).unwrap());
}

#[test]
fn close_order_ties_go_to_the_lower_market_key() {
    let a = leg(1, 100, 0, 10);
    let b = leg(2, 100, 0, 10);
    for order in [CLOSE_ORDER_WORST_HEALTH, CLOSE_ORDER_LARGEST_NOTIONAL] {
        assert!(closes_before(order, &a, &b).unwrap());
        assert!(!closes_before(order, &b, &a).unwrap());
        assert!(!closes_before(order, &a, &a).unwrap(), "a market never outranks itself");
    }
}

#[test]
fn close_order_proof_shows_the_round_unavailable() {
    // No round ever opened, ended, at the end, or out of quota.
    assert!(round_unavailable(0, 10, 0, 5));
    assert!(round_unavailable(100, 10, 0, 100));
    assert!(round_unavailable(100, 10, 10, 50));
    assert!(round_unavailable(100, 10, 11, 50));
    // Open with quota left: the higher market must be filled first.
    assert!(!round_unavailable(100, 10, 9, 99));
}

#[test]
fn fair_lots_only_when_allocated_this_round() {
    assert_eq!(fair_lots_now(1_000, 1_000, 7), 7);
    assert_eq!(fair_lots_now(900, 1_000, 7), 0, "allocated for an earlier round");
    assert_eq!(fair_lots_now(0, 1_000, 7), 0, "never allocated");
    assert_eq!(fair_lots_now(0, 0, 7), 0, "no round");
}

#[test]
fn bankruptcy_equity_moves_the_traded_leg_to_the_mark() {
    // A short of 1 unit (10^6 atoms) loses 1,000 price units × 10^6 cash.
    let e = equity_at_mark(5_000_000_000_000 * BASE_SCALE, -1_000_000, 101_000, 100_000).unwrap();
    assert_eq!(e, 5_000_000_000_000 - 1_000_000_000);
    // A long gains.
    let e = equity_at_mark(0, 1_000_000, 101_000, 100_000).unwrap();
    assert_eq!(e, 1_000_000_000);
    // Equity is floored to cash units (against the victim).
    assert_eq!(equity_at_mark(-1, 0, 1, 1).unwrap(), -1);
    assert_eq!(equity_at_mark(BASE_SCALE - 1, 0, 1, 1).unwrap(), 0);
}

#[test]
fn realized_loss_is_counted_in_whole_atoms_up() {
    let atom = BASE_SCALE * BASE_SCALE;
    assert_eq!(loss_atoms(0).unwrap(), 0);
    assert_eq!(loss_atoms(atom).unwrap(), 0, "a gain is no loss");
    assert_eq!(loss_atoms(-1).unwrap(), 1);
    assert_eq!(loss_atoms(-atom).unwrap(), 1);
    assert_eq!(loss_atoms(-atom - 1).unwrap(), 2);
}

#[test]
fn liquidation_fee_schedule_charges_no_taker_and_no_rebate() {
    use crate::instructions::settlement::clearing_funding_fees::{charges_priced, FeeSchedule};
    let zero = vec![0u8; PerpMarket::LEN - 8];
    let mut m = <PerpMarket as AnchorDeserialize>::deserialize(&mut zero.as_slice()).unwrap();
    m.taker_fee_ppm = 500;
    m.maker_fee_ppm = 200;
    let s = FeeSchedule::liquidation(&m);
    assert_eq!((s.taker_ppm, s.maker_ppm, s.designated), (0, 200, false));
    let c = charges_priced(&s, 1_000_000, 100_000_000, 100_000_000, FeeRole::Maker).unwrap();
    assert_eq!((c.taker_slot, c.maker_rebate), (0, false));
    assert!(c.maker_slot > 0);
    m.maker_fee_ppm = -100;
    let s = FeeSchedule::liquidation(&m);
    assert_eq!(s.maker_ppm, 0, "a rebate maker earns none");
    let c = charges_priced(&s, 1_000_000, 100_000_000, 100_000_000, FeeRole::Maker).unwrap();
    assert_eq!((c.taker_slot, c.maker_slot, c.maker_rebate), (0, 0, false));
}

#[test]
fn a_fill_beyond_the_lock_limit_is_refused_by_name() {
    let code = |r: Result<()>| match r {
        Ok(()) => None,
        Err(anchor_lang::error::Error::AnchorError(e)) => Some(e.error_code_number),
        Err(e) => panic!("unexpected {e:?}"),
    };
    let over = Some(u32::from(LiquidationError::FillOverAccountLimit));
    // Exactly at the limit passes; one more is refused.
    assert_eq!(code(require_within_lock_limit(64 - FILL_FIXED_KEYS, 0)), None);
    assert_eq!(code(require_within_lock_limit(64 - FILL_FIXED_KEYS - 7, 7)), None);
    assert_eq!(code(require_within_lock_limit(64 - FILL_FIXED_KEYS, 1)), over);
    // An eight-market maker with two counted mints, a line and its own event
    // against an eight-market victim filled in its last market.
    assert_eq!(code(require_within_lock_limit(21 + 4 + 3 + 1, 7)), over);
    // Without its line it no longer fits either since the fill takes the
    // three settlement-rate accounts (32 fixed + 26 + 7 = 65). A locked
    // maker has no snapshot route: the keeper takes another maker. With one
    // counted mint it fits.
    assert_eq!(code(require_within_lock_limit(21 + 4 + 1, 7)), over);
    assert_eq!(code(require_within_lock_limit(21 + 2 + 1, 7)), None);
}

#[test]
fn proofs_are_needed_for_every_counted_market_ranked_before() {
    let legs = [leg(1, 300, 0, 0), leg(2, 200, 0, 0), leg(3, 100, 0, 0)];
    let mut markets: Vec<crate::state::EventMarket> = legs
        .iter()
        .map(|l| crate::state::EventMarket { market: l.market, demand_counted: true, ..Default::default() })
        .collect();
    let m = |k: u8| Pubkey::new_from_array([k; 32]);
    assert_eq!(ranked_before(&markets, &legs, CLOSE_ORDER_WORST_HEALTH, &m(3)).unwrap().len(), 2);
    assert_eq!(ranked_before(&markets, &legs, CLOSE_ORDER_WORST_HEALTH, &m(1)).unwrap().len(), 0);
    // A market whose demand left needs no proof.
    markets[0].demand_counted = false;
    assert_eq!(ranked_before(&markets, &legs, CLOSE_ORDER_WORST_HEALTH, &m(3)).unwrap().len(), 1);
}

fn snapshot_read(equity: i128, im: u128, mm: u128, leg: Option<SnapshotMarket>) -> MakerSnapshotRead {
    MakerSnapshotRead {
        equity,
        im,
        mm,
        leg,
        cash_at: 0,
        debt: 0,
        shares_bps: vec![],
        recognized: 0,
    }
}

const X: i128 = 1_000_000; // exact units per cash unit

/// A maker opening a new leg on its snapshot: IM at the higher price and
/// the order's rate; one exact unit short is refused.
#[test]
fn maker_snapshot_health_opening_needs_im() {
    // Opens 10 base atoms at a mark of 100 with 10% IM: notional 1,000,
    // IM 100 cash units; fee 5 out of cash.
    let d = MakerFillDelta {
        quantity_before: 0,
        quantity: 10,
        basis: 1_000,
        cash_delta: -5 * X,
        mark: 100,
        im_bps: 1_000,
        mm_bps: 500,
    };
    assert!(require_maker_health_on_snapshot(&snapshot_read(105 * X, 0, 0, None), d).is_ok());
    assert_eq!(
        require_maker_health_on_snapshot(&snapshot_read(105 * X - 1, 0, 0, None), d).unwrap_err(),
        error!(ClearingError::Health)
    );
}

/// A cash fall charges the collateral counted under its share cap only
/// for own cash (cash above the line's debt at part 2): with all the cash
/// borrowed, the same fill needs no more than its IM; with the cash the
/// trader's own, half its fall (a 50 % share) is charged too.
#[test]
fn maker_snapshot_charge_counts_own_cash_only() {
    let d = MakerFillDelta {
        quantity_before: 0,
        quantity: 10,
        basis: 1_000,
        cash_delta: -5 * X,
        mark: 100,
        im_bps: 1_000,
        mm_bps: 500,
    };
    let read = |equity: i128, debt: u128| MakerSnapshotRead {
        cash_at: 20 * X,
        debt,
        shares_bps: vec![5_000],
        recognized: 100,
        ..snapshot_read(equity, 0, 0, None)
    };
    let check =
        |equity: i128, debt: u128| require_maker_health_on_snapshot(&read(equity, debt), d);
    let health = || error!(ClearingError::Health);
    // Own cash 20 → 15: a fall of 5, half of it (rounded up) charged: 3.
    assert!(check(108 * X, 0).is_ok());
    assert_eq!(check(108 * X - 1, 0).unwrap_err(), health());
    // Debt 15: own cash 5 → 0, half of 5 rounded up: 3 again.
    assert!(check(108 * X, 15).is_ok());
    assert_eq!(check(108 * X - 1, 15).unwrap_err(), health());
    // All 20 borrowed: no own cash falls, no charge.
    assert!(check(105 * X, 20).is_ok());
    assert_eq!(check(105 * X - 1, 20).unwrap_err(), health());
}

/// The traded leg is valued at the lower of its profit at the mark and at
/// the anchor, and its requirement at the higher price: a price move
/// toward the maker since the snapshot gives no extra room.
#[test]
fn maker_snapshot_health_is_conservative_on_price() {
    let m = Pubkey::new_unique();
    let leg = SnapshotMarket {
        market: m,
        cross: true,
        quantity: 10,
        anchor_mark: 100,
        im_req: 100 * X as u128,
        mm_req: 50 * X as u128,
        upnl: 0,
        ..SnapshotMarket::default()
    };
    // Adds 10 more at 110 (mark 110): the new leg's profit is 100 at the
    // mark but 0 at the anchor 100 (basis 2,100: 20 × 100 − 2,100 = −100).
    let d = MakerFillDelta {
        quantity_before: 10,
        quantity: 20,
        basis: 2_100,
        cash_delta: 0,
        mark: 110,
        im_bps: 1_000,
        mm_bps: 500,
    };
    // IM: max(20 × 110 × 10%, 100 × 2) = 220; equity 1,000 − 0 + (−100).
    let read = snapshot_read(1_000 * X, 100 * X as u128, 50 * X as u128, Some(leg));
    assert!(require_maker_health_on_snapshot(&read, d).is_ok());
    let tight = snapshot_read(320 * X - 1, 100 * X as u128, 50 * X as u128, Some(leg));
    assert_eq!(require_maker_health_on_snapshot(&tight, d).unwrap_err(), error!(ClearingError::Health));
    let exact = snapshot_read(320 * X, 100 * X as u128, 50 * X as u128, Some(leg));
    assert!(require_maker_health_on_snapshot(&exact, d).is_ok(), "equity 220 against IM 220");
}

/// A reducing maker needs only MM after the fill.
#[test]
fn maker_snapshot_health_reducing_needs_mm() {
    let m = Pubkey::new_unique();
    let leg = SnapshotMarket {
        market: m,
        cross: true,
        quantity: 10,
        anchor_mark: 100,
        im_req: 100 * X as u128,
        mm_req: 50 * X as u128,
        upnl: 0,
        ..SnapshotMarket::default()
    };
    let d = MakerFillDelta {
        quantity_before: 10,
        quantity: 5,
        basis: 500,
        cash_delta: 0,
        mark: 100,
        im_bps: 1_000,
        mm_bps: 500,
    };
    // MM after: 50 − 50 + max(25, 25) = 25.
    let read = |e| snapshot_read(e, 100 * X as u128, 50 * X as u128, Some(leg));
    assert!(require_maker_health_on_snapshot(&read(25 * X), d).is_ok());
    assert!(require_maker_health_on_snapshot(&read(25 * X - 1), d).is_err());
}

/// The canonical two-entry Ed25519 data: count, padding, both offset
/// records, then each entry's key, a zero signature and its digest.
fn two_entries(entries: [(Pubkey, [u8; 32]); 2]) -> Vec<u8> {
    let mut d = vec![2, 0];
    for i in 0..2u16 {
        let base = 30 + 128 * i;
        for v in [base + 32, u16::MAX, base, u16::MAX, base + 96, 32, u16::MAX] {
            d.extend_from_slice(&v.to_le_bytes());
        }
    }
    for (key, digest) in entries {
        d.extend_from_slice(key.as_ref());
        d.extend_from_slice(&[0; 64]);
        d.extend_from_slice(&digest);
    }
    d
}

fn signer_code(d: &[u8], maker: (&Pubkey, &[u8; 32]), key: &Pubkey) -> Option<u32> {
    match order_signer_in(d, maker, key) {
        Ok(()) => None,
        Err(Error::AnchorError(e)) => Some(e.error_code_number),
        Err(other) => panic!("unexpected error {other:?}"),
    }
}

/// Entry 1's key is compared only on the exact canonical two-entry layout;
/// a non-canonical one passes this check and is left to the shared verifier
/// (`Binding`), never reported as the wrong key.
#[test]
fn order_signer_reads_entry_one_only_on_the_canonical_layout() {
    let agent = Pubkey::new_from_array([7; 32]);
    let digest = [8u8; 32];
    let key = Pubkey::new_from_array([9; 32]);
    let other = Pubkey::new_from_array([10; 32]);
    let maker = (&agent, &digest);
    let wrong = Some(u32::from(LiquidationError::NotLiquidationKey));
    let good = two_entries([(agent, digest), (key, [11; 32])]);
    assert_eq!(signer_code(&good, maker, &key), None);
    let signed_by_other = two_entries([(agent, digest), (other, [11; 32])]);
    assert_eq!(signer_code(&signed_by_other, maker, &key), wrong);
    // Non-canonical forms of the other-key instruction: left to the verifier.
    let mut padding = signed_by_other.clone();
    padding[1] = 1;
    assert_eq!(signer_code(&padding, maker, &key), None, "padding byte");
    for entry in 0..2 {
        for field in 0..7 {
            let mut d = signed_by_other.clone();
            let at = 2 + 14 * entry + 2 * field;
            let v = u16::from_le_bytes([d[at], d[at + 1]]).wrapping_add(1);
            d[at..at + 2].copy_from_slice(&v.to_le_bytes());
            assert_eq!(
                signer_code(&d, maker, &key),
                None,
                "entry {entry} offset field {field}"
            );
        }
    }
    let mut swapped = signed_by_other.clone();
    let (a, b) = (swapped[2..16].to_vec(), swapped[16..30].to_vec());
    swapped[2..16].copy_from_slice(&b);
    swapped[16..30].copy_from_slice(&a);
    assert_eq!(
        signer_code(&swapped, maker, &key),
        None,
        "offset records swapped"
    );
    let mut count = signed_by_other.clone();
    count[0] = 3;
    assert_eq!(signer_code(&count, maker, &key), None, "count");
    assert_eq!(
        signer_code(&signed_by_other[..285], maker, &key),
        None,
        "short"
    );
    let mut long = signed_by_other.clone();
    long.push(0);
    assert_eq!(signer_code(&long, maker, &key), None, "padded");
    let not_maker = two_entries([(other, digest), (other, [11; 32])]);
    assert_eq!(
        signer_code(&not_maker, maker, &key),
        None,
        "entry 0 not the maker's"
    );
    assert_eq!(signer_code(&[], maker, &key), None, "empty");
}
