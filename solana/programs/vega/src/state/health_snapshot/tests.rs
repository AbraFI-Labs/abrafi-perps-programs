use super::*;

#[test]
fn snapshot_layout_pinned() {
    let s = HealthSnapshot {
        version: HEALTH_SNAPSHOT_VERSION,
        bump: 1,
        trader_account: Pubkey::new_unique(),
        pool: Pubkey::new_unique(),
        payer: Pubkey::new_unique(),
        data: SnapshotData {
            markets: vec![SnapshotMarket::default(); MAX_SNAPSHOT_MARKETS],
            mints: vec![SnapshotMint::default(); MAX_SNAPSHOT_MINTS],
            ..SnapshotData::default()
        },
    };
    // At capacity the serialized snapshot fills the account exactly.
    let mut data = Vec::new();
    s.try_serialize(&mut data).unwrap();
    assert_eq!(data.len(), HealthSnapshot::LEN);
    assert!(HealthSnapshot::LEN <= 10_240);
    // Pinned: the SDK's account table follows it.
    assert_eq!(HealthSnapshot::LEN, 2_035);
    assert_eq!(HEALTH_SNAPSHOT_VERSION, 3);
}

#[test]
fn young_boundary() {
    let d = SnapshotData {
        parts_done: SNAPSHOT_PART_POSITIONS,
        part1_ts: 1_000,
        ..SnapshotData::default()
    };
    assert!(d.young(1_009, 10).unwrap());
    // Exactly the max age old: still young (part 2 still accepts it).
    assert!(d.young(1_010, 10).unwrap());
    assert!(!d.young(1_011, 10).unwrap());
    // No part written: never young.
    let empty = SnapshotData::default();
    assert!(!empty.young(0, 10).unwrap());
    // A clock before part 1 is still young (age negative < max).
    assert!(d.young(900, 10).unwrap());
    assert!(SnapshotData {
        part1_ts: i64::MIN,
        ..d.clone()
    }
    .young(i64::MAX, 10)
    .is_err());
}

fn err_code(r: Result<()>) -> u32 {
    match r {
        Err(Error::AnchorError(e)) => e.error_code_number,
        other => panic!("expected an Anchor error, got {other:?}"),
    }
}

/// A reduction applies only to a complete snapshot (`SnapshotIncomplete`)
/// that lists the market (`SnapshotMismatch`); a refused one changes nothing.
#[test]
fn a_reduction_needs_a_complete_snapshot_listing_the_market() {
    use crate::errors::LiquidationError;
    let market = Pubkey::new_unique();
    let leg = SnapshotMarket {
        market,
        cross: true,
        quantity: -10,
        notional: 1_000,
        anchor_mark: 100,
        anchor_safety: 100,
        im_req: 50,
        mm_req: 30,
        funding_sequence: 0,
        upnl: 0,
    };
    let mut d = SnapshotData {
        parts_done: SNAPSHOT_PART_POSITIONS,
        markets: vec![leg],
        equity: 500,
        im: 50,
        mm: 30,
        ..Default::default()
    };
    let before = d.clone();
    let code = err_code(d.apply_reduction(&market, -5, -500, 0, 0));
    assert_eq!(code, u32::from(LiquidationError::SnapshotIncomplete));
    assert_eq!(d, before);
    d.parts_done = SNAPSHOT_COMPLETE;
    let before = d.clone();
    let code = err_code(d.apply_reduction(&Pubkey::new_unique(), -5, -500, 0, 0));
    assert_eq!(code, u32::from(LiquidationError::SnapshotMismatch));
    assert_eq!(d, before);
    d.apply_reduction(&market, -5, -500, 0, 0).unwrap();
    assert_eq!(d.markets[0].quantity, -5);
}

#[test]
fn rebasing_values_each_share_once_at_the_latest_rate() {
    const S: i128 = 1_000_000_000_000; // one share, cash-scale units
    const E: i128 = 1_000_000; // exact units per cash unit
    // 1,000 shares valued at 0.95 in the equity.
    let mut d = SnapshotData {
        equity: 950 * S * E,
        rate_at: 950_000_000,
        shares_at: 1_000 * S,
        ..Default::default()
    };
    // Rebased at 1.05: +100 USD, the rate moves.
    d.rebase_rate(1_050_000_000).unwrap();
    assert_eq!((d.equity, d.rate_at), (1_050 * S * E, 1_050_000_000));
    // A fill at 1.05 debits 500 shares (-525 USD) and the writer records
    // the 500 left; a later step at 1.00 values only those 500 again.
    d.equity -= 525 * S * E;
    d.shares_at = 500 * S;
    d.rebase_rate(1_000_000_000).unwrap();
    assert_eq!(d.equity, 500 * S * E, "500 shares at 1.00, not the 1,000 of part 2");
    // The same rate again changes nothing.
    d.rebase_rate(1_000_000_000).unwrap();
    assert_eq!(d.equity, 500 * S * E);
}
