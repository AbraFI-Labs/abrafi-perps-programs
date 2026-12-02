use super::*;

#[test]
fn a_party_of_the_victims_wallet_is_not_taken() {
    let (victim, other) = (Pubkey::new_unique(), Pubkey::new_unique());
    assert!(require_other_wallet(&other, &victim).is_ok());
    assert_eq!(
        require_other_wallet(&victim, &victim).unwrap_err(),
        error!(LiquidationError::AdlIneligible),
        "the victim's own wallet (every sub-account)"
    );
}

#[test]
fn the_ranking_window_is_the_round_interval() {
    assert_eq!(adl_window(119, 60).unwrap(), 1);
    assert_eq!(adl_window(120, 60).unwrap(), 2);
    assert_eq!(adl_window(-1, 60).unwrap(), -1);
    assert!(adl_window(5, 0).is_err());
}

fn snapshot_market(market: Pubkey, quantity: i128, anchor: u64) -> SnapshotMarket {
    SnapshotMarket {
        market,
        cross: true,
        quantity,
        anchor_mark: anchor,
        funding_sequence: 4,
        ..SnapshotMarket::default()
    }
}

#[test]
fn the_adl_leg_must_match_the_snapshot() {
    let m = Pubkey::new_unique();
    let r = LegCheck {
        market: m,
        mark: 1_000,
        funding_sequence: 4,
        band_bps: 100,
    };
    assert!(snapshot_leg(&[snapshot_market(m, -5, 1_000)], &r, -5).is_ok());
    let code = |legs: &[SnapshotMarket], live| snapshot_leg(legs, &r, live).unwrap_err();
    assert_eq!(code(&[], -5), error!(LiquidationError::SnapshotMismatch), "not listed");
    assert_eq!(code(&[snapshot_market(m, -4, 1_000)], -5), error!(LiquidationError::SnapshotMismatch), "another size");
    let mut isolated = snapshot_market(m, -5, 1_000);
    isolated.cross = false;
    assert_eq!(code(&[isolated], -5), error!(LiquidationError::SnapshotMismatch), "isolated");
    let mut moved = snapshot_market(m, -5, 1_000);
    moved.funding_sequence = 3;
    assert_eq!(code(&[moved], -5), error!(LiquidationError::SnapshotSettingsChanged), "a funding interval since");
    // A 1% band measured from the anchor: 991 holds 1,000, 989 does not.
    assert!(snapshot_leg(&[snapshot_market(m, -5, 991)], &r, -5).is_ok());
    assert_eq!(code(&[snapshot_market(m, -5, 989)], -5), error!(LiquidationError::SnapshotPriceMoved));
}

#[test]
fn rank_moves_the_leg_to_the_mark_and_needs_profit_and_equity() {
    let m = Pubkey::new_unique();
    let r = LegCheck {
        market: m,
        mark: 110,
        funding_sequence: 4,
        band_bps: 10_000,
    };
    let leg = |upnl| PartyLeg {
        entry: PositionEntry {
            market: m,
            quantity: 10,
            basis_numerator: 1_000,
            funding_index: 0,
        },
        entry_index: 0,
        upnl,
    };
    // Equity 1,000 (exact × 10^6) at the anchor 100, the leg of 10 moved to
    // 110: 1,100.
    let legs = [snapshot_market(m, 10, 100)];
    let exact = 1_000 * BASE_SCALE;
    let rank = rank_from(&legs, exact, 7, leg(100), &r).unwrap();
    assert_eq!((rank.equity, rank.mm), (1_100 * BASE_SCALE, 7));
    assert_eq!(rank.score, crate::math::liquidation::adl_score(100, 1_100 * BASE_SCALE).unwrap().unwrap());
    assert_eq!(rank_from(&legs, exact, 0, leg(0), &r).err().unwrap(), error!(LiquidationError::AdlIneligible), "no profit");
    assert_eq!(
        rank_from(&legs, -101 * BASE_SCALE, 0, leg(100), &r).err().unwrap(),
        error!(LiquidationError::AdlIneligible),
        "equity 0 at the mark"
    );
}
