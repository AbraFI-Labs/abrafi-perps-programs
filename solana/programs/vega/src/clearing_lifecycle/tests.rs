use super::*;
use crate::clearing_core::CLEARING_PORTFOLIO_LEN;
use crate::instructions::settlement::auth::order::*;

const NOW: i64 = 1_800_000_000;
const MARKET: Pubkey = Pubkey::new_from_array([9; 32]);
const AGENT: Pubkey = Pubkey::new_from_array([2; 32]);

fn portfolio() -> ClearingPortfolio {
    let mut data = vec![0u8; CLEARING_PORTFOLIO_LEN];
    data[..8].copy_from_slice(ClearingPortfolio::DISCRIMINATOR);
    let mut p = ClearingPortfolio::try_deserialize(&mut data.as_slice()).unwrap();
    p.history_version = HISTORY_VERSION;
    p
}

/// A GTC buy with client id and nonce `id`, expiring `life` seconds after NOW.
fn order(id: u64, life: i64) -> SignedOrder {
    SignedOrder {
        market: "BTC-PERP".into(),
        side: SIDE_BUY,
        otype: OTYPE_LIMIT,
        limit_price: 100_000_000,
        trigger_price: 0,
        trigger_source: TRIGGER_SOURCE_NONE,
        trigger_direction: TRIGGER_DIRECTION_NONE,
        trigger_max_age_secs: 0,
        size: 10,
        tif: TIF_GTC,
        reduce_only: false,
        post_only: false,
        margin_mode: MARGIN_CROSS,
        leverage_bps: 200_000,
        initial_margin_bps: 0,
        client_order_id: id,
        parent_order_id: 0,
        oco_group_id: 0,
        trader: Pubkey::new_from_array([1; 32]),
        account_index: 0,
        agent: AGENT,
        nonce: id,
        expiry: NOW + life,
    }
}

fn group(expiry: i64, tag: u64) -> u64 {
    ((expiry as u64) << OCO_EXPIRY_SHIFT) | tag
}

fn rec(p: &mut ClearingPortfolio, o: &SignedOrder, filled: u64, now: i64) -> Result<()> {
    record(p, o, MARKET, [o.nonce as u8; 32], filled, now)
}

#[track_caller]
fn refused(r: Result<()>, e: ClearingError) {
    match r.unwrap_err() {
        anchor_lang::error::Error::AnchorError(a) => {
            assert_eq!(a.error_code_number, u32::from(e), "{}", a.error_name)
        }
        other => panic!("expected {e:?}, got {other:?}"),
    }
}

/// Fills orders 1..=n, each living `life` seconds, and checks the history.
fn filled(n: u64, life: i64) -> ClearingPortfolio {
    let mut p = portfolio();
    for id in 1..=n {
        rec(&mut p, &order(id, life), 1, NOW).unwrap();
    }
    assert_eq!(u64::from(p.history_count), n);
    validate(&p).unwrap();
    p
}

#[test]
fn entry_length_matches_its_serialization() {
    let e = ExecutionHistory::default();
    assert_eq!(e.try_to_vec().unwrap().len(), HISTORY_ENTRY_LEN);
    assert_eq!(HISTORY_ENTRY_LEN, 145);
}

/// An order must expire after the floor: at the floor it is refused, one
/// second above it is recorded.
#[test]
fn record_refuses_an_expiry_at_or_below_the_floor() {
    let mut p = portfolio();
    let o = order(1, 600);
    p.history_expiry_floor = o.expiry;
    refused(rec(&mut p, &o, 1, NOW), ClearingError::HistoryRetired);
    p.history_expiry_floor = o.expiry - 1;
    rec(&mut p, &o, 1, NOW).unwrap();
    validate(&p).unwrap();
}

/// An order that has expired is refused even with no floor.
#[test]
fn record_refuses_an_expired_order() {
    let mut p = portfolio();
    refused(
        rec(&mut p, &order(1, 0), 1, NOW),
        ClearingError::HistoryRetired,
    );
    refused(
        rec(&mut p, &order(1, -5), 1, NOW),
        ClearingError::HistoryRetired,
    );
}

/// The lifetime bound is inclusive at `now + L`, for every time-in-force
/// and for reduce-only orders too; a `now` near `i64::MAX` does not
/// overflow.
#[test]
fn record_enforces_the_maximum_order_lifetime() {
    for (tif, reduce_only) in [
        (TIF_GTC, false),
        (TIF_IOC, false),
        (TIF_FOK, false),
        (TIF_GTC, true),
    ] {
        let mut p = portfolio();
        let mut o = order(1, MAX_ORDER_LIFETIME_SECS + 1);
        o.tif = tif;
        o.reduce_only = reduce_only;
        refused(rec(&mut p, &o, 1, NOW), ClearingError::OrderLifetimeTooLong);
        o.expiry = NOW + MAX_ORDER_LIFETIME_SECS;
        rec(&mut p, &o, 1, NOW).unwrap();
    }
    let mut p = portfolio();
    let mut o = order(1, 0);
    o.expiry = i64::MAX;
    refused(
        rec(&mut p, &o, 1, i64::MAX - 1),
        ClearingError::OrderLifetimeTooLong,
    );
    refused(rec(&mut p, &o, 1, NOW), ClearingError::OrderLifetimeTooLong);
}

/// An OCO group id must carry the order's expiry in its high bits, and the
/// expiry must be below 2^32.
#[test]
fn record_binds_the_oco_group_to_the_expiry() {
    let mut p = portfolio();
    let mut o = order(1, 600);
    o.oco_group_id = group(o.expiry + 1, 1);
    refused(rec(&mut p, &o, 1, NOW), ClearingError::OcoExpiryMismatch);
    o.oco_group_id = 1;
    refused(rec(&mut p, &o, 1, NOW), ClearingError::OcoExpiryMismatch);
    o.oco_group_id = group(o.expiry, (1 << OCO_EXPIRY_SHIFT) - 1);
    rec(&mut p, &o, 1, NOW).unwrap();
    assert!(oco_expiry_bound(0, i64::MAX));
    assert!(!oco_expiry_bound(
        group(OCO_EXPIRY_LIMIT, 1),
        OCO_EXPIRY_LIMIT
    ));
    assert!(oco_expiry_bound(
        group(OCO_EXPIRY_LIMIT - 1, 1),
        OCO_EXPIRY_LIMIT - 1
    ));
    assert!(!oco_expiry_bound(1, -1));
    assert!(group(OCO_EXPIRY_LIMIT - 1, (1 << OCO_EXPIRY_SHIFT) - 1) < 1 << 53);
}

/// Once the winner of an OCO group is pruned, every sibling has expired
/// with it and is refused, however the clock moves afterwards.
#[test]
fn an_oco_sibling_stays_refused_after_the_winner_is_pruned() {
    let mut p = portfolio();
    let mut w = order(1, 600);
    w.oco_group_id = group(w.expiry, 1);
    let mut s = order(2, 600);
    s.oco_group_id = w.oco_group_id;
    rec(&mut p, &w, 1, NOW).unwrap();
    refused(rec(&mut p, &s, 1, NOW), ClearingError::OcoConsumed);
    rec(&mut p, &w, 2, NOW + 1).unwrap();
    prune_expired(&mut p, w.expiry);
    assert_eq!(p.history_count, 0);
    for now in [NOW, NOW + 599, w.expiry] {
        refused(rec(&mut p, &s, 1, now), ClearingError::HistoryRetired);
    }
    let mut late = s.clone();
    late.expiry += 1;
    refused(rec(&mut p, &late, 1, NOW), ClearingError::OcoExpiryMismatch);
}

/// `record` prunes every expired entry before its checks, on every call,
/// raising the floor to the largest expiry removed (never past `now`).
#[test]
fn record_prunes_expired_entries_first() {
    let mut p = portfolio();
    for (id, life) in [(1, 100), (2, 5_000), (3, 200), (4, 300)] {
        rec(&mut p, &order(id, life), 1, NOW).unwrap();
    }
    rec(&mut p, &order(5, 600), 1, NOW + 250).unwrap();
    let left: Vec<u64> = p.history[..usize::from(p.history_count)]
        .iter()
        .map(|e| e.client_order_id)
        .collect();
    assert_eq!(left, vec![2, 4, 5]);
    assert_eq!(p.history_expiry_floor, NOW + 200);
    assert!(p.history[3..]
        .iter()
        .all(|e| *e == ExecutionHistory::default()));
    validate(&p).unwrap();
    // Nothing expired: the floor and the entries stay.
    rec(&mut p, &order(6, 600), 1, NOW + 250).unwrap();
    assert_eq!((p.history_count, p.history_expiry_floor), (4, NOW + 200));
}

/// A full history of live orders refuses a 33rd opening order; once one
/// expires, the next fill frees its entry.
#[test]
fn a_full_history_refuses_until_an_entry_expires() {
    let mut p = filled(32, 600);
    p.history[31].expiry = NOW + 10;
    refused(
        rec(&mut p, &order(33, 600), 1, NOW),
        ClearingError::Capacity,
    );
    // Further fills of orders already recorded still go through.
    rec(&mut p, &order(1, 600), 2, NOW).unwrap();
    rec(&mut p, &order(33, 600), 1, NOW + 10).unwrap();
    assert_eq!(p.history_count, 32);
    assert_eq!(p.history_expiry_floor, NOW + 10);
}

/// A reduce-only order outside an OCO group is never added, so a full
/// history never stops a close; it still meets every other check.
#[test]
fn a_reduce_only_order_closes_with_a_full_history() {
    let mut p = filled(32, MAX_ORDER_LIFETIME_SECS);
    let mut close = order(40, 600);
    close.reduce_only = true;
    rec(&mut p, &close, 3, NOW).unwrap();
    rec(&mut p, &close, 5, NOW).unwrap();
    assert_eq!(p.history_count, 32);
    refused(rec(&mut p, &close, 11, NOW), ClearingError::Replay);
    // Its client id or (agent, nonce) may not collide with another entry.
    let mut taken = close.clone();
    taken.client_order_id = 7;
    refused(rec(&mut p, &taken, 1, NOW), ClearingError::ClientIdentity);
    let mut taken = close.clone();
    taken.nonce = 7;
    refused(rec(&mut p, &taken, 1, NOW), ClearingError::ClientIdentity);
    // A reduce-only OCO member is recorded, so it needs a free entry.
    close.oco_group_id = group(close.expiry, 1);
    refused(rec(&mut p, &close, 1, NOW), ClearingError::Capacity);
}

/// A child fills only while its parent's entry is live: once the parent
/// expires (and so is pruned on the next record) the child fails with
/// `Parent`, and a reduce-only parent, never recorded, cannot be named.
#[test]
fn a_child_dies_with_its_parent() {
    let mut p = portfolio();
    let parent = order(1, 600);
    rec(&mut p, &parent, 1, NOW).unwrap();
    let mut child = order(2, 900);
    child.side = SIDE_SELL;
    child.reduce_only = true;
    child.parent_order_id = 1;
    rec(&mut p, &child, 1, NOW).unwrap();
    rec(&mut p, &child, 2, parent.expiry - 1).unwrap();
    refused(rec(&mut p, &child, 3, parent.expiry), ClearingError::Parent);
    let mut q = portfolio();
    let mut ro_parent = parent.clone();
    ro_parent.reduce_only = true;
    rec(&mut q, &ro_parent, 1, NOW).unwrap();
    refused(rec(&mut q, &child, 1, NOW), ClearingError::Parent);
}

/// After its entry is pruned, an order is refused even with the clock set
/// back; a new order may reuse its client id.
#[test]
fn a_pruned_order_stays_refused_when_the_clock_goes_back() {
    let mut p = portfolio();
    let o = order(1, 600);
    rec(&mut p, &o, 1, NOW).unwrap();
    prune_expired(&mut p, o.expiry + 50);
    assert_eq!((p.history_count, p.history_expiry_floor), (0, o.expiry));
    refused(rec(&mut p, &o, 2, NOW), ClearingError::HistoryRetired);
    let mut reuse = order(1, 700);
    reuse.nonce = 2;
    rec(&mut p, &reuse, 1, NOW).unwrap();
}

/// A cancel tombstone drops entries outside an OCO group at or below it,
/// for the portfolio or for the named agent only, and never moves the
/// floor, so a far-expiry cancelled order cannot end live orders.
#[test]
fn a_cancel_drops_non_oco_entries_without_moving_the_floor() {
    let mut p = portfolio();
    let far = order(1, MAX_ORDER_LIFETIME_SECS);
    let mut oco = order(2, 600);
    oco.oco_group_id = group(oco.expiry, 1);
    let mut other = order(3, 600);
    other.agent = Pubkey::new_from_array([8; 32]);
    let live = order(4, 600);
    for o in [&far, &oco, &other, &live] {
        rec(&mut p, o, 1, NOW).unwrap();
    }
    drop_cancelled(&mut p, 0, &[(AGENT, 3)]);
    let left: Vec<u64> = p.history[..usize::from(p.history_count)]
        .iter()
        .map(|e| e.client_order_id)
        .collect();
    assert_eq!(left, vec![2, 3, 4]);
    assert_eq!(p.history_expiry_floor, 0);
    drop_cancelled(&mut p, 3, &[]);
    assert_eq!(p.history_count, 2);
    assert_eq!(p.history_expiry_floor, 0);
    rec(&mut p, &order(5, 60), 1, NOW).unwrap();
    validate(&p).unwrap();
}

/// `validate` refuses a nonzero reserved field, an entry at or below the
/// floor, an OCO group without its expiry, and an unknown version.
#[test]
fn validate_refuses_the_new_corruptions() {
    let mut o = order(1, 600);
    o.oco_group_id = group(o.expiry, 1);
    let mut p = portfolio();
    rec(&mut p, &o, 1, NOW).unwrap();
    validate(&p).unwrap();
    let cases: [fn(&mut ClearingPortfolio); 5] = [
        |q| q.history_reserved[7] = 1,
        |q| q.history_expiry_floor = q.history[0].expiry,
        |q| q.history[0].oco_group_id ^= 1 << OCO_EXPIRY_SHIFT,
        |q| q.history_version = 1,
        |q| q.history[0].expiry = OCO_EXPIRY_LIMIT,
    ];
    for (i, corrupt) in cases.iter().enumerate() {
        let mut q = p.clone();
        corrupt(&mut q);
        match validate(&q).unwrap_err() {
            anchor_lang::error::Error::AnchorError(a) => {
                assert_eq!(
                    a.error_code_number,
                    u32::from(ClearingError::Binding),
                    "case {i}"
                )
            }
            other => panic!("case {i}: expected Binding, got {other:?}"),
        }
    }
}
