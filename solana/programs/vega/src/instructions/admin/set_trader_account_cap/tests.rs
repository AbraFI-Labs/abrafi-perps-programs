//! The cap setter's bounds: any change from 1 up to the compiled maximum.
use super::*;

fn code(r: Result<()>) -> Option<u32> {
    match r {
        Ok(()) => None,
        Err(Error::AnchorError(e)) => Some(e.error_code_number),
        Err(other) => panic!("{other:?}"),
    }
}

#[test]
fn any_change_from_one_up_to_the_maximum_is_accepted() {
    let unchanged = Some(u32::from(SettlementError::TraderAccountCapUnchanged));
    let zero = Some(u32::from(SettlementError::TraderAccountCapZero));
    let above_max = Some(u32::from(SettlementError::TraderAccountCapAboveMax));
    let cases = [
        (10, 11, None),
        (10, 20, None),
        (19, 20, None),
        (10, 9, None),
        (10, 5, None),
        (10, 1, None),
        (20, 1, None),
        (1, 20, None),
        (10, 10, unchanged),
        (20, 20, unchanged),
        (1, 1, unchanged),
        (10, 0, zero),
        (10, 21, above_max),
        (20, 21, above_max),
        (10, u16::MAX, above_max),
        // An unchanged value is reported first, even when it is also too high.
        (u16::MAX, u16::MAX, unchanged),
        (30, 25, above_max),
    ];
    for (current, new_cap, expected) in cases {
        assert_eq!(
            code(check_trader_account_cap(current, new_cap)),
            expected,
            "{current} -> {new_cap}"
        );
    }
}

/// The retired "never lowered" code keeps its number and is never returned.
#[test]
fn retired_not_increased_code_keeps_its_number() {
    assert_eq!(
        u32::from(SettlementError::TraderAccountCapNotIncreased),
        9124
    );
    let source = include_str!("../set_trader_account_cap.rs");
    assert!(!source.contains("TraderAccountCapNotIncreased"));
}
