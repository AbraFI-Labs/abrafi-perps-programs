use super::LiquidityError as E;
use anchor_lang::error::ERROR_CODE_OFFSET;

/// Every variant with its pinned code. Append new variants here; never edit a
/// line that is already deployed.
const PINNED: &[(E, u32, &str)] = &[
    (E::Unauthorized, 10000, "Unauthorized"),
    (E::NotUpgradeAuthority, 10001, "NotUpgradeAuthority"),
    (E::InvalidAuthority, 10002, "InvalidAuthority"),
    (E::NoPendingRole, 10003, "NoPendingRole"),
    (E::InvalidCaller, 10004, "InvalidCaller"),
    (
        E::InterfaceVersionMismatch,
        10005,
        "InterfaceVersionMismatch",
    ),
    (E::Paused, 10006, "Paused"),
    (E::BorrowDisabled, 10007, "BorrowDisabled"),
    (E::SalesDisabled, 10008, "SalesDisabled"),
    (E::OnHold, 10009, "OnHold"),
    (E::ZeroAmount, 10010, "ZeroAmount"),
    (E::BelowMinBorrow, 10011, "BelowMinBorrow"),
    (E::InsufficientPoolCash, 10012, "InsufficientPoolCash"),
    (E::DebtLimitExceeded, 10013, "DebtLimitExceeded"),
    (E::NothingToRepay, 10014, "NothingToRepay"),
    (E::RecordMismatch, 10015, "RecordMismatch"),
    (E::InvalidTraderAccount, 10016, "InvalidTraderAccount"),
    (E::InvalidRateParams, 10017, "InvalidRateParams"),
    (E::BuyerInactive, 10018, "BuyerInactive"),
    (E::CollateralNotBought, 10019, "CollateralNotBought"),
    (E::BuyerUnderfunded, 10020, "BuyerUnderfunded"),
    (E::SaleLimitExceeded, 10021, "SaleLimitExceeded"),
    (E::SlippageExceeded, 10022, "SlippageExceeded"),
    (E::KeeperPriceOutOfBand, 10023, "KeeperPriceOutOfBand"),
    (E::InvalidOracle, 10024, "InvalidOracle"),
    (E::OracleStale, 10025, "OracleStale"),
    (E::OracleConfidence, 10026, "OracleConfidence"),
    (E::InvalidMint, 10027, "InvalidMint"),
    (E::InvalidTokenProgram, 10028, "InvalidTokenProgram"),
    (E::InvalidTokenAccount, 10029, "InvalidTokenAccount"),
    (
        E::UnsupportedMintExtension,
        10030,
        "UnsupportedMintExtension",
    ),
    (E::InvalidVegaVault, 10031, "InvalidVegaVault"),
    (E::DelegateMissing, 10032, "DelegateMissing"),
    (E::TransferAmountMismatch, 10033, "TransferAmountMismatch"),
    (E::DuplicateAccount, 10034, "DuplicateAccount"),
    (E::PremiumTooHigh, 10035, "PremiumTooHigh"),
    (E::MathOverflow, 10036, "MathOverflow"),
    (E::InvalidPrice, 10037, "InvalidPrice"),
    (E::InvalidDebtPool, 10038, "InvalidDebtPool"),
    (E::UsdafNotSellable, 10039, "UsdafNotSellable"),
    (E::InvalidSaleParams, 10040, "InvalidSaleParams"),
    (E::PoolVaultShort, 10041, "PoolVaultShort"),
    (E::AutoRepayDisabled, 10042, "AutoRepayDisabled"),
    (E::InvalidDestination, 10043, "InvalidDestination"),
    (E::AccountingInvariant, 10044, "AccountingInvariant"),
    (E::AuthorizationExceeded, 10045, "AuthorizationExceeded"),
    (E::AuthorizationBelowUsed, 10046, "AuthorizationBelowUsed"),
    (E::PoolCapacityExceeded, 10047, "PoolCapacityExceeded"),
    (E::ReservationExceeded, 10048, "ReservationExceeded"),
    (E::ReserveDisabled, 10049, "ReserveDisabled"),
    (E::StaleConsent, 10050, "StaleConsent"),
    (E::InsufficientFreeCash, 10051, "InsufficientFreeCash"),
    (E::InvalidLineParams, 10052, "InvalidLineParams"),
    (E::LineRecordMissing, 10053, "LineRecordMissing"),
    (E::AuctionDisabled, 10054, "AuctionDisabled"),
    (E::AuctionPaused, 10055, "AuctionPaused"),
    (E::AuctionMarketDisabled, 10056, "AuctionMarketDisabled"),
    (E::InvalidAuctionParams, 10057, "InvalidAuctionParams"),
    (E::LotMismatch, 10058, "LotMismatch"),
    (E::LotExpired, 10059, "LotExpired"),
    (E::PriceMismatch, 10060, "PriceMismatch"),
    (E::LotQuantityExceeded, 10061, "LotQuantityExceeded"),
    (E::BelowMinimumFill, 10062, "BelowMinimumFill"),
    (E::BelowLimitPrice, 10063, "BelowLimitPrice"),
    (E::BuyerNotAllowed, 10064, "BuyerNotAllowed"),
    (E::KeeperRewardNotApproved, 10065, "KeeperRewardNotApproved"),
    (E::ProceedsLocked, 10066, "ProceedsLocked"),
    (E::LotNotConvertible, 10067, "LotNotConvertible"),
    (E::DiscountNotBelowHaircut, 10068, "DiscountNotBelowHaircut"),
    (E::InvalidCollateralEntry, 10069, "InvalidCollateralEntry"),
    (E::LenderLossNotRecorded, 10070, "LenderLossNotRecorded"),
    (E::ResizeDisabled, 10071, "ResizeDisabled"),
    (E::ReReserveRequired, 10072, "ReReserveRequired"),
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
        E::Unauthorized => 10000,
        E::NotUpgradeAuthority => 10001,
        E::InvalidAuthority => 10002,
        E::NoPendingRole => 10003,
        E::InvalidCaller => 10004,
        E::InterfaceVersionMismatch => 10005,
        E::Paused => 10006,
        E::BorrowDisabled => 10007,
        E::SalesDisabled => 10008,
        E::OnHold => 10009,
        E::ZeroAmount => 10010,
        E::BelowMinBorrow => 10011,
        E::InsufficientPoolCash => 10012,
        E::DebtLimitExceeded => 10013,
        E::NothingToRepay => 10014,
        E::RecordMismatch => 10015,
        E::InvalidTraderAccount => 10016,
        E::InvalidRateParams => 10017,
        E::BuyerInactive => 10018,
        E::CollateralNotBought => 10019,
        E::BuyerUnderfunded => 10020,
        E::SaleLimitExceeded => 10021,
        E::SlippageExceeded => 10022,
        E::KeeperPriceOutOfBand => 10023,
        E::InvalidOracle => 10024,
        E::OracleStale => 10025,
        E::OracleConfidence => 10026,
        E::InvalidMint => 10027,
        E::InvalidTokenProgram => 10028,
        E::InvalidTokenAccount => 10029,
        E::UnsupportedMintExtension => 10030,
        E::InvalidVegaVault => 10031,
        E::DelegateMissing => 10032,
        E::TransferAmountMismatch => 10033,
        E::DuplicateAccount => 10034,
        E::PremiumTooHigh => 10035,
        E::MathOverflow => 10036,
        E::InvalidPrice => 10037,
        E::InvalidDebtPool => 10038,
        E::UsdafNotSellable => 10039,
        E::InvalidSaleParams => 10040,
        E::PoolVaultShort => 10041,
        E::AutoRepayDisabled => 10042,
        E::InvalidDestination => 10043,
        E::AccountingInvariant => 10044,
        E::AuthorizationExceeded => 10045,
        E::AuthorizationBelowUsed => 10046,
        E::PoolCapacityExceeded => 10047,
        E::ReservationExceeded => 10048,
        E::ReserveDisabled => 10049,
        E::StaleConsent => 10050,
        E::InsufficientFreeCash => 10051,
        E::InvalidLineParams => 10052,
        E::LineRecordMissing => 10053,
        E::AuctionDisabled => 10054,
        E::AuctionPaused => 10055,
        E::AuctionMarketDisabled => 10056,
        E::InvalidAuctionParams => 10057,
        E::LotMismatch => 10058,
        E::LotExpired => 10059,
        E::PriceMismatch => 10060,
        E::LotQuantityExceeded => 10061,
        E::BelowMinimumFill => 10062,
        E::BelowLimitPrice => 10063,
        E::BuyerNotAllowed => 10064,
        E::KeeperRewardNotApproved => 10065,
        E::ProceedsLocked => 10066,
        E::LotNotConvertible => 10067,
        E::DiscountNotBelowHaircut => 10068,
        E::InvalidCollateralEntry => 10069,
        E::LenderLossNotRecorded => 10070,
        E::ResizeDisabled => 10071,
        E::ReReserveRequired => 10072,
    }
}

#[test]
fn pin_table_is_complete_and_contiguous() {
    for (variant, code, _) in PINNED {
        assert_eq!(pinned_code(*variant), *code);
    }
    let last = PINNED.last().unwrap().1;
    assert_eq!(PINNED.len() as u32, last - 10000 + 1);
    for (i, (_, code, _)) in PINNED.iter().enumerate() {
        assert_eq!(*code, 10000 + i as u32);
    }
    assert!(10000 > ERROR_CODE_OFFSET);
}

#[test]
fn range_is_clear_of_vega_ranges() {
    // Vega: VegaError and module-local enums from 6000, the last range
    // (`CopyError`) ending at 9599. vega-oracle plans 11000. vega-liquidity
    // owns 10000..=10999.
    let last = PINNED.last().unwrap().1;
    assert!(last <= 10999);
    assert!(PINNED.first().unwrap().1 >= 10000);
}
