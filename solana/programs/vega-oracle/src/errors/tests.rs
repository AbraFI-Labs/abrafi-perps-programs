use super::OracleError as E;
use anchor_lang::error::ERROR_CODE_OFFSET;

/// Every variant with its pinned code. Append new variants here; never edit a
/// line that is already deployed.
const PINNED: &[(E, u32, &str)] = &[
    (
        E::UnauthorizedUpgradeAuthority,
        11000,
        "UnauthorizedUpgradeAuthority",
    ),
    (E::UnauthorizedOracleAdmin, 11001, "UnauthorizedOracleAdmin"),
    (E::UnauthorizedNominee, 11002, "UnauthorizedNominee"),
    (E::NoPendingAdmin, 11003, "NoPendingAdmin"),
    (E::UnauthorizedPublisher, 11004, "UnauthorizedPublisher"),
    (E::StalePublish, 11005, "StalePublish"),
    (E::InvalidParameter, 11006, "InvalidParameter"),
    (E::DeviationTooLarge, 11007, "DeviationTooLarge"),
    (E::MathOverflow, 11008, "MathOverflow"),
    (
        E::UnsupportedAccountVersion,
        11009,
        "UnsupportedAccountVersion",
    ),
    (E::ExpoMismatch, 11010, "ExpoMismatch"),
    (E::StaleNomination, 11011, "StaleNomination"),
    (E::PublisherIsAdmin, 11012, "PublisherIsAdmin"),
    (E::PremiumHourNotAfterLast, 11013, "PremiumHourNotAfterLast"),
    (E::PublishInFuture, 11014, "PublishInFuture"),
];

#[test]
fn error_codes_are_pinned() {
    for (variant, code, name) in PINNED {
        assert_eq!(u32::from(*variant), *code, "{name}");
        assert_eq!(variant.name(), *name);
    }
}

/// No wildcard arm: adding a variant stops this file compiling until the
/// variant is appended here and to `PINNED`.
fn pinned_code(e: E) -> u32 {
    match e {
        E::UnauthorizedUpgradeAuthority => 11000,
        E::UnauthorizedOracleAdmin => 11001,
        E::UnauthorizedNominee => 11002,
        E::NoPendingAdmin => 11003,
        E::UnauthorizedPublisher => 11004,
        E::StalePublish => 11005,
        E::InvalidParameter => 11006,
        E::DeviationTooLarge => 11007,
        E::MathOverflow => 11008,
        E::UnsupportedAccountVersion => 11009,
        E::ExpoMismatch => 11010,
        E::StaleNomination => 11011,
        E::PublisherIsAdmin => 11012,
        E::PremiumHourNotAfterLast => 11013,
        E::PublishInFuture => 11014,
    }
}

#[test]
fn pin_table_is_complete_and_contiguous() {
    for (variant, code, _) in PINNED {
        assert_eq!(pinned_code(*variant), *code);
    }
    let last = PINNED.last().unwrap().1;
    assert_eq!(PINNED.len() as u32, last - 11000 + 1);
    for (i, (_, code, _)) in PINNED.iter().enumerate() {
        assert_eq!(*code, 11000 + i as u32);
    }
    assert!(11000 > ERROR_CODE_OFFSET);
}

#[test]
fn range_is_clear_of_vega_and_liquidity_ranges() {
    // Vega ends at 9599; vega-liquidity owns 10000..=10999.
    let last = PINNED.last().unwrap().1;
    assert!(PINNED.first().unwrap().1 >= 11000);
    assert!(last <= 11999);
}
