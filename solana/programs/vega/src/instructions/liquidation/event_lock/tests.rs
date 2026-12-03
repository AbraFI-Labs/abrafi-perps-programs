use super::*;

#[test]
fn only_moves_toward_zero_reduce() {
    // Long 100: selling up to 100 reduces; buying or selling past 0 does not.
    assert!(leg_reduces(100, false, 1));
    assert!(leg_reduces(100, false, 100));
    assert!(!leg_reduces(100, false, 101));
    assert!(!leg_reduces(100, true, 1));
    // Short 100: the mirror.
    assert!(leg_reduces(-100, true, 100));
    assert!(!leg_reduces(-100, true, 101));
    assert!(!leg_reduces(-100, false, 1));
    // Flat: any leg opens risk; a zero leg changes nothing.
    assert!(!leg_reduces(0, true, 1));
    assert!(!leg_reduces(0, false, 1));
    assert!(leg_reduces(0, true, 0));
    assert!(leg_reduces(i128::MIN, true, u64::MAX));
}

#[test]
fn locked_leg_rules() {
    let free = FundingCash::default();
    let locked = FundingCash {
        liquidation_event_seq: 4,
        ..FundingCash::default()
    };
    let code = |r: Result<()>| r.unwrap_err();
    require_locked_leg_reduces(&free, 0, true, 5).unwrap();
    refuse_locked_leg(&free, 0, true, 5).unwrap();
    require_locked_leg_reduces(&locked, 10, false, 5).unwrap();
    assert_eq!(
        code(require_locked_leg_reduces(&locked, 10, true, 5)),
        LiquidationError::EventLocked.into()
    );
    assert_eq!(
        code(refuse_locked_leg(&locked, 10, false, 11)),
        LiquidationError::EventLocked.into()
    );
    assert_eq!(
        code(refuse_locked_leg(&locked, 10, false, 5)),
        LiquidationError::DemandStale.into()
    );
}

#[test]
fn demand_follows_the_live_size() {
    assert_eq!(demand_after(100, 60), (60, 40));
    assert_eq!(demand_after(100, 0), (0, 100));
    // The live size above the demand (it only ever falls) changes nothing.
    assert_eq!(demand_after(50, 80), (50, 0));
}

#[test]
fn delta_applies_to_complete_cross_legs_only() {
    use crate::state::{SnapshotData, SnapshotMarket, SNAPSHOT_COMPLETE, SNAPSHOT_PART_POSITIONS};
    let cross = Pubkey::new_unique();
    let isolated = Pubkey::new_unique();
    let mut d = SnapshotData {
        parts_done: SNAPSHOT_COMPLETE,
        markets: vec![
            SnapshotMarket {
                market: cross,
                cross: true,
                ..SnapshotMarket::default()
            },
            SnapshotMarket {
                market: isolated,
                cross: false,
                ..SnapshotMarket::default()
            },
        ],
        ..SnapshotData::default()
    };
    assert!(delta_applies(&d, &cross));
    // An isolated leg is not in the cross totals: its close voids the
    // snapshot instead of crediting back a loss the totals never held.
    assert!(!delta_applies(&d, &isolated));
    assert!(!delta_applies(&d, &Pubkey::new_unique()), "market not listed");
    d.parts_done = SNAPSHOT_PART_POSITIONS;
    assert!(!delta_applies(&d, &cross), "between the parts");
}
