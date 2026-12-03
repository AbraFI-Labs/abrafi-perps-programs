//! Error-code tests: every code pinned by number (`code_pins`), the enums'
//! ranges kept apart, the hand-kept IDL error table complete, and retired
//! codes never reused.

mod code_pins;

use super::*;

/// No two error enums compiled into the program share a code: each enum's
/// first..=last code range is disjoint from every other one. The last variant
/// listed must be the enum's last; appending a variant means updating it here.
#[test]
fn error_enum_code_ranges_do_not_overlap() {
    use super::RetiredWithdrawalError;
    use super::DebtInterestError;
    use super::LegacyDebtError;
    use super::{
        BookLiquidationError, BookWaterfallError, DefaultInsuranceError, RetiredInsuranceError,
    };
    use crate::accounting_version::AccountingVersionError;
    use crate::clearing_core::ClearingError;
    use crate::clearing_state::ClearingDepositError;
    use crate::instructions::admin::clearing_funding_debt_domain_controls::DebtDomainControlError;
    use crate::instructions::admin::clearing_funding_state::FundingAdmissionError;
    use crate::instructions::copy::copy_mandate::CopyMandateError;
    use crate::instructions::settlement::auth::order::OrderError;
    use crate::instructions::settlement::auth::settle_order::SignedOrderError;

    let ranges: Vec<(&str, u32, u32)> = vec![
        (
            "VegaError",
            VegaError::Unauthorized.into(),
            VegaError::AgentIsRoleKey.into(),
        ),
        (
            "ClearingDepositError",
            ClearingDepositError::Version.into(),
            ClearingDepositError::CanonicalQuote.into(),
        ),
        (
            "AccountingVersionError",
            AccountingVersionError::Version.into(),
            AccountingVersionError::InvalidState.into(),
        ),
        (
            "ClearingError",
            ClearingError::Binding.into(),
            ClearingError::OcoExpiryMismatch.into(),
        ),
        (
            "OrderError",
            OrderError::InvalidSide.into(),
            OrderError::MissingWorstPrice.into(),
        ),
        (
            "SignedOrderError",
            SignedOrderError::ReduceOnlyViolation.into(),
            SignedOrderError::TooManyGroupLegs.into(),
        ),
        (
            "FundingAdmissionError",
            FundingAdmissionError::Binding.into(),
            FundingAdmissionError::Obligations.into(),
        ),
        (
            "DebtDomainControlError",
            DebtDomainControlError::ActivationDisabled.into(),
            DebtDomainControlError::CensusRequired.into(),
        ),
        (
            "DefaultInsuranceError",
            DefaultInsuranceError::NotDefault.into(),
            DefaultInsuranceError::Progress.into(),
        ),
        (
            "SettlementRateError",
            SettlementRateError::SettlementRateUnavailable.into(),
            SettlementRateError::RateStateUnchanged.into(),
        ),
        (
            "LegacyDebtError",
            LegacyDebtError::HistoricalReceiptRequired.into(),
            LegacyDebtError::HistoricalReceiptRequired.into(),
        ),
        (
            "BookLiquidationError",
            BookLiquidationError::BookLiquidationDisabled.into(),
            BookLiquidationError::ActionUnsupported.into(),
        ),
        (
            "RetiredInsuranceError",
            RetiredInsuranceError::NotMigratable.into(),
            RetiredInsuranceError::Attribution.into(),
        ),
        (
            "BookWaterfallError",
            BookWaterfallError::Math.into(),
            BookWaterfallError::InsufficientCustody.into(),
        ),
        (
            "RetiredWithdrawalError",
            RetiredWithdrawalError::PreparationStale.into(),
            RetiredWithdrawalError::DeficitBootstrapNotFresh.into(),
        ),
        (
            "DebtInterestError",
            DebtInterestError::InterestTermsPending.into(),
            DebtInterestError::InterestTermsPending.into(),
        ),
        (
            "CopyMandateError",
            CopyMandateError::Binding.into(),
            CopyMandateError::MandateStillActive.into(),
        ),
        (
            "SettlementError",
            SettlementError::UnauthorizedSubmitter.into(),
            SettlementError::NoHeldFees.into(),
        ),
        (
            "CollateralError",
            CollateralError::AssetNotActive.into(),
            CollateralError::ThresholdInvalid.into(),
        ),
        (
            "CreditLineError",
            CreditLineError::NoConsent.into(),
            CreditLineError::SelfFundedTrade.into(),
        ),
        (
            "CollateralAuctionError",
            CollateralAuctionError::SaleNotRequired.into(),
            CollateralAuctionError::PendingLossOpen.into(),
        ),
        (
            "CopyError",
            CopyError::InvalidCeiling.into(),
            CopyError::SelfTrade.into(),
        ),
        (
            "StrategyError",
            StrategyError::Binding.into(),
            StrategyError::FollowerCannotLead.into(),
        ),
        (
            "ComplianceError",
            ComplianceError::Binding.into(),
            ComplianceError::ApprovalNotTopLevel.into(),
        ),
        (
            "MarketRulesError",
            MarketRulesError::MarketHalted.into(),
            MarketRulesError::MarketChangeConfigInvalid.into(),
        ),
        (
            "LiquidationError",
            LiquidationError::PolicyDisabled.into(),
            LiquidationError::LiquidationOrderSuperseded.into(),
        ),
        (
            "LiquidationRecoveryError",
            LiquidationRecoveryError::LiquidationFeeOwed.into(),
            LiquidationRecoveryError::ReleasedPositionOpen.into(),
        ),
    ];
    for (name, first, last) in &ranges {
        assert!(first <= last, "{name}");
        // Below vega-liquidity's 10000 range.
        assert!(*last < 10_000, "{name}");
    }
    for (i, (a, a_first, a_last)) in ranges.iter().enumerate() {
        for (b, b_first, b_last) in &ranges[i + 1..] {
            assert!(
                a_last < b_first || b_last < a_first,
                "{a} {a_first}..={a_last} overlaps {b} {b_first}..={b_last}"
            );
        }
    }
}

/// Every `#[error_code]` enum in the crate is listed in full in the IDL
/// error table (`idl_protocol.rs`), so clients can decode every code the
/// program can return. The table is kept by hand because Anchor's IDL
/// printer ignores explicit offsets; this test catches a variant or an
/// enum added without a table entry. Exclusions are codes the program no
/// longer raises and that stay registered only so they are never reused.
#[test]
fn idl_error_table_lists_every_error_variant() {
    use std::collections::{BTreeMap, BTreeSet};
    const EXCLUDED_ENUMS: [&str; 7] = [
        "LegacyDebtError",       // 8300: deleted in-Vega debt routes.
        "RetiredWithdrawalError", // 8800-8803: deleted withdrawal routes.
        "BookWaterfallError",    // 8650-8661: deleted book-liquidation waterfall.
        "BookLiquidationError",  // 8500-8514: deleted book-liquidation routes.
        "RetiredInsuranceError", // 8600-8604: deleted second insurance-account routes.
        "DefaultInsuranceError", // 8200-8203: deleted default-insurance routes.
        "DebtInterestError",     // 8900: deleted in-Vega debt interest code.
    ];
    const EXCLUDED_VARIANTS: [(&str, &str); 2] = [
        ("SettlementError", "PendingGainSlotsFull"), // 9108: no longer returned.
        ("LiquidationError", "LegacyLiquidationClosed"), // 9966: old routes removed.
    ];
    fn rust_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                rust_files(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    // Variants of every `#[error_code]` enum, by enum name.
    let mut declared: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            let t = line.trim();
            if !(t.starts_with("#[error_code") || t.starts_with("#[anchor_lang::error_code")) {
                continue;
            }
            let head = lines[i + 1..]
                .iter()
                .map(|l| l.trim())
                .find(|l| !l.starts_with("#[") && !l.starts_with("//"))
                .unwrap();
            let name = head
                .strip_prefix("pub enum ")
                .and_then(|h| h.strip_suffix(" {"))
                .unwrap_or_else(|| panic!("{}: {head}", file.display()));
            let mut variants = Vec::new();
            // An attribute (`#[msg(..)]`) may span several lines.
            let mut in_attribute = false;
            for body in lines[i + 1..]
                .iter()
                .map(|l| l.trim())
                .skip_while(|l| !l.starts_with("pub enum "))
                .skip(1)
            {
                if in_attribute || body.starts_with("#[") {
                    in_attribute = !body.ends_with(']');
                    continue;
                }
                if body == "}" {
                    break;
                }
                if body.is_empty() || body.starts_with("//") {
                    continue;
                }
                let ident: String = body
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                assert!(!ident.is_empty(), "{name}: unparsed line {body:?}");
                variants.push(ident);
            }
            assert!(
                declared.insert(name.to_string(), variants).is_none(),
                "{name} declared twice"
            );
        }
    }
    assert!(declared.len() >= 19, "found only {:?}", declared.keys());
    // The hand-kept table: `add_errors!(path::Enum, [A, B, ...])`.
    let table = std::fs::read_to_string(src.join("idl_protocol.rs")).unwrap();
    let mut listed: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for chunk in table.split("add_errors!(").skip(1) {
        let (path, rest) = chunk.split_once(',').unwrap();
        let name = path.trim().rsplit("::").next().unwrap().to_string();
        let body = rest.split_once('[').unwrap().1.split_once(']').unwrap().0;
        let variants = body
            .split(',')
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .collect();
        assert!(
            listed.insert(name.clone(), variants).is_none(),
            "{name} listed twice"
        );
    }
    for (name, variants) in &declared {
        if EXCLUDED_ENUMS.contains(&name.as_str()) {
            assert!(!listed.contains_key(name), "{name} is excluded but listed");
            continue;
        }
        let table_row = listed
            .get(name)
            .unwrap_or_else(|| panic!("{name} is missing from the IDL error table"));
        let expected: BTreeSet<&str> = variants
            .iter()
            .map(String::as_str)
            .filter(|v| !EXCLUDED_VARIANTS.contains(&(name.as_str(), v)))
            .collect();
        let got: BTreeSet<&str> = table_row.iter().map(String::as_str).collect();
        assert_eq!(
            got.len(),
            table_row.len(),
            "{name}: a variant is listed twice"
        );
        assert_eq!(
            got, expected,
            "{name}: IDL error table differs from the enum"
        );
    }
    for name in listed.keys() {
        assert!(
            declared.contains_key(name),
            "{name} is listed but not declared"
        );
    }
}

/// Codes that are retired are never reused: the enums no longer exported
/// to the IDL still declare their whole ranges, `LegacyLiquidationClosed`
/// keeps 9966, and no `LiquidationError` variant takes 9921, 9959 (the
/// removed `SnapshotDeltaApplied`) or 9962.
#[test]
fn retired_codes_stay_reserved() {
    use super::{
        BookLiquidationError, BookWaterfallError, DefaultInsuranceError, RetiredInsuranceError,
        LiquidationError,
    };
    for (first, last, range) in [
        (
            u32::from(DefaultInsuranceError::NotDefault),
            u32::from(DefaultInsuranceError::Progress),
            (8200, 8203),
        ),
        (
            u32::from(BookLiquidationError::BookLiquidationDisabled),
            u32::from(BookLiquidationError::ActionUnsupported),
            (8500, 8514),
        ),
        (
            u32::from(RetiredInsuranceError::NotMigratable),
            u32::from(RetiredInsuranceError::Attribution),
            (8600, 8604),
        ),
        (
            u32::from(BookWaterfallError::Math),
            u32::from(BookWaterfallError::InsufficientCustody),
            (8650, 8661),
        ),
    ] {
        assert_eq!((first, last), range);
    }
    assert_eq!(u32::from(LiquidationError::LegacyLiquidationClosed), 9966);
    let source = include_str!("../../errors.rs");
    let block = source
        .split("pub enum LiquidationError {")
        .nth(1)
        .and_then(|rest| rest.split("\n}").next())
        .unwrap();
    assert!(block.contains("= 58,") && block.contains("= 60,"));
    assert!(!block.contains("= 59,"), "9959 is retired, never reused");
    // 9921 and 9962 belonged to removed liquidation variants.
    assert!(block.contains("= 20,") && block.contains("= 22,"));
    assert!(!block.contains("= 21,"), "9921 is retired, never reused");
    assert!(block.contains("= 61,") && block.contains("= 63,"));
    assert!(!block.contains("= 62,"), "9962 is retired, never reused");
}
