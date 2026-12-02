use super::RegistryError as E;
use anchor_lang::error::ERROR_CODE_OFFSET;

/// Every variant with its pinned code. Append new variants here; never edit a
/// line that is already deployed.
const PINNED: &[(E, u32, &str)] = &[
    (
        E::UnauthorizedUpgradeAuthority,
        12000,
        "UnauthorizedUpgradeAuthority",
    ),
    (E::UnauthorizedAdmin, 12001, "UnauthorizedAdmin"),
    (
        E::UnauthorizedComplianceAuthority,
        12002,
        "UnauthorizedComplianceAuthority",
    ),
    (E::UnauthorizedNominee, 12003, "UnauthorizedNominee"),
    (E::NoPendingKey, 12004, "NoPendingKey"),
    (E::RoleConflict, 12005, "RoleConflict"),
    (E::InvalidParameter, 12006, "InvalidParameter"),
    (E::InvalidLevel, 12007, "InvalidLevel"),
    (E::InvalidWallet, 12008, "InvalidWallet"),
    (E::InvalidCaseId, 12009, "InvalidCaseId"),
    (E::NotRestricted, 12010, "NotRestricted"),
    (
        E::UnsupportedAccountVersion,
        12011,
        "UnsupportedAccountVersion",
    ),
    (E::RestrictionMismatch, 12012, "RestrictionMismatch"),
    (E::MathOverflow, 12013, "MathOverflow"),
    (E::OwnRecord, 12014, "OwnRecord"),
    (E::CaseMismatch, 12015, "CaseMismatch"),
    (E::NoComplianceAuthority, 12016, "NoComplianceAuthority"),
    (E::UnauthorizedGuardian, 12017, "UnauthorizedGuardian"),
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
        E::UnauthorizedUpgradeAuthority => 12000,
        E::UnauthorizedAdmin => 12001,
        E::UnauthorizedComplianceAuthority => 12002,
        E::UnauthorizedNominee => 12003,
        E::NoPendingKey => 12004,
        E::RoleConflict => 12005,
        E::InvalidParameter => 12006,
        E::InvalidLevel => 12007,
        E::InvalidWallet => 12008,
        E::InvalidCaseId => 12009,
        E::NotRestricted => 12010,
        E::UnsupportedAccountVersion => 12011,
        E::RestrictionMismatch => 12012,
        E::MathOverflow => 12013,
        E::OwnRecord => 12014,
        E::CaseMismatch => 12015,
        E::NoComplianceAuthority => 12016,
        E::UnauthorizedGuardian => 12017,
    }
}

#[test]
fn pin_table_is_complete_and_contiguous() {
    for (variant, code, _) in PINNED {
        assert_eq!(pinned_code(*variant), *code);
    }
    let last = PINNED.last().unwrap().1;
    assert_eq!(PINNED.len() as u32, last - 12000 + 1);
    for (i, (_, code, _)) in PINNED.iter().enumerate() {
        assert_eq!(*code, 12000 + i as u32);
    }
    assert!(12000 > ERROR_CODE_OFFSET);
}

#[test]
fn range_is_clear_of_the_other_programs() {
    // Vega ends at 9999 (its last module enum starts at 9900);
    // vega-liquidity owns 10000..=10999 and vega-oracle 11000..=11999.
    assert!(PINNED.first().unwrap().1 >= 12000);
    assert!(PINNED.last().unwrap().1 <= 12999);
}
