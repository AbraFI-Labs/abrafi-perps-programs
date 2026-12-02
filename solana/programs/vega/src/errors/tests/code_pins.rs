//! Every error code of every `#[error_code]` enum in the program, pinned by
//! number. Codes are append-only: a renumbered, reordered or reused code
//! fails here. Each enum's pin list must name as many variants as its source
//! declares, so a new variant without its number fails too, and every
//! `#[error_code]` enum under `src/` must be one of `PINNED_ENUMS`.

/// The enums pinned below, one test each.
const PINNED_ENUMS: [&str; 27] = [
    "VegaError",
    "SettlementError",
    "CollateralError",
    "CreditLineError",
    "CollateralAuctionError",
    "CopyError",
    "StrategyError",
    "ComplianceError",
    "MarketRulesError",
    "LiquidationError",
    "LiquidationRecoveryError",
    "DefaultInsuranceError",
    "BookLiquidationError",
    "RetiredInsuranceError",
    "BookWaterfallError",
    "LegacyDebtError",
    "RetiredWithdrawalError",
    "DebtInterestError",
    "SettlementRateError",
    "SignedOrderError",
    "OrderError",
    "DebtDomainControlError",
    "FundingAdmissionError",
    "CopyMandateError",
    "ClearingDepositError",
    "AccountingVersionError",
    "ClearingError",
];

/// Checks each pin and that `pins` names every variant `name` declares in
/// `src`. The pinned codes must also be distinct: a variant pinned twice
/// would otherwise make up the count for a new variant left unpinned.
fn pinned<E, const N: usize>(src: &str, name: &str, pins: [(E, u32); N])
where
    u32: From<E>,
{
    assert_eq!(
        declared_variants(src, name),
        N,
        "{name}: every declared variant must be pinned"
    );
    let mut seen = std::collections::BTreeSet::new();
    for (code, expected) in pins {
        assert_eq!(u32::from(code), expected, "{name}");
        assert!(seen.insert(expected), "{name}: code {expected} is pinned twice");
    }
}

/// The variants declared in the body of `pub enum {name}` in `src`, with
/// comments and attributes (`#[msg(..)]`) left out.
fn declared_variants(src: &str, name: &str) -> usize {
    let head = format!("pub enum {name} {{");
    let start = src
        .find(&head)
        .unwrap_or_else(|| panic!("{name} is not declared in its file"))
        + head.len();
    let mut kept = String::new();
    let mut chars = src[start..].chars().peekable();
    // Nesting inside an attribute; strings are skipped whole.
    let mut attr = 0usize;
    while let Some(c) = chars.next() {
        match c {
            '/' if chars.peek() == Some(&'/') => {
                for d in chars.by_ref() {
                    if d == '\n' {
                        break;
                    }
                }
            }
            '"' => {
                while let Some(d) = chars.next() {
                    match d {
                        '\\' => {
                            chars.next();
                        }
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '#' if attr == 0 && chars.peek() == Some(&'[') => {
                chars.next();
                attr = 1;
            }
            '[' | '(' if attr > 0 => attr += 1,
            ']' | ')' if attr > 0 => attr -= 1,
            '}' if attr == 0 => break,
            _ if attr == 0 => kept.push(c),
            _ => {}
        }
    }
    kept.split(',').filter(|v| !v.trim().is_empty()).count()
}

/// A pin list that names one code twice fails even when its length matches
/// the declared count.
#[test]
#[should_panic(expected = "Twice: code 7 is pinned twice")]
fn a_code_pinned_twice_fails() {
    pinned::<u32, 2>("pub enum Twice { A, B }", "Twice", [(7, 7), (7, 7)]);
}

/// Every `#[error_code]` enum under `src/` is pinned here.
#[test]
fn every_error_enum_is_pinned() {
    fn walk(dir: &std::path::Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path).unwrap();
                let attr = ["#[", "error_code"].concat();
                let mut lines = text.lines();
                while let Some(line) = lines.next() {
                    if !line.trim_start().starts_with(&attr) {
                        continue;
                    }
                    let decl = lines
                        .by_ref()
                        .find(|l| l.contains("pub enum "))
                        .unwrap_or_else(|| panic!("{}: no enum after the attribute", path.display()));
                    let name = decl.split("pub enum ").nth(1).unwrap();
                    out.push(name.trim_end_matches(|c: char| c == '{' || c.is_whitespace()).to_string());
                }
            }
        }
    }
    let mut found = vec![];
    walk(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut found);
    found.sort();
    let mut pinned: Vec<String> = PINNED_ENUMS.iter().map(|s| s.to_string()).collect();
    pinned.sort();
    assert_eq!(found, pinned, "every #[error_code] enum has a pin test");
}

#[test]
fn vega_error_codes_are_pinned() {
    use crate::errors::VegaError as E;
    let pins = [
        (E::Unauthorized, 6000),
        (E::Paused, 6001),
        (E::ZeroAmount, 6002),
        (E::InsufficientMargin, 6003),
        (E::MaxOiExceeded, 6004),
        (E::InvalidSide, 6005),
        (E::PositionNotFound, 6006),
        (E::MaxPositionsReached, 6007),
        (E::MarketNotActive, 6008),
        (E::SlippageExceeded, 6009),
        (E::PositionHealthy, 6010),
        (E::InvalidOracle, 6011),
        (E::MathOverflow, 6012),
        (E::FundingNotReady, 6013),
        (E::MarketFull, 6014),
        (E::InvalidLeverage, 6015),
        (E::OrderTooSmall, 6016),
        (E::MaxTotalOiExceeded, 6017),
        (E::MissingCpiAccounts, 6018),
        (E::SwoonCpiFailed, 6019),
        (E::CollateralNotEnabled, 6020),
        (E::CollateralMismatch, 6021),
        (E::MaxCollateralReached, 6022),
        (E::CollateralNotFound, 6023),
        (E::InsufficientCollateral, 6024),
        (E::PortfolioHealthy, 6025),
        (E::InvalidHaircut, 6026),
        (E::InvalidYieldIndex, 6027),
        (E::RedemptionUnavailable, 6028),
        (E::InvalidTier, 6029),
        (E::Tier2DirectMintForbidden, 6030),
        (E::NotTier1, 6031),
        (E::NotTier2, 6032),
        (E::SwapSlippageExceeded, 6033),
        (E::OracleSanityFailed, 6034),
        (E::AttestationRequired, 6035),
        (E::AttestationAlreadyConsumed, 6036),
        (E::AttestationMismatch, 6037),
        (E::RealVerifierRequired, 6038),
        (E::UnauthorizedAttestor, 6039),
        (E::ReserveInvariantViolation, 6040),
        (E::WithdrawalExceedsLiquidTranche, 6041),
        (E::TimelockNotElapsed, 6042),
        (E::NoPendingChange, 6043),
        (E::ReserveMintMismatch, 6044),
        (E::AltAfHaircutTooLow, 6045),
        (E::NotAltAf, 6046),
        (E::ConcentrationCapExceeded, 6047),
        (E::AgentWithdrawForbidden, 6048),
        (E::AgentPermissionMissing, 6049),
        (E::AgentRevoked, 6050),
        (E::AgentTraderMismatch, 6051),
        (E::AgentMismatch, 6052),
        (E::AgentExpired, 6053),
        (E::AgentNonceReplay, 6054),
        (E::AgentSignatureMissing, 6055),
        (E::Ed25519MalformedInstruction, 6056),
        (E::InvalidOrderType, 6057),
        (E::InvalidTimeInForce, 6058),
        (E::FillInconsistent, 6059),
        (E::EmptyBatch, 6060),
        (E::SidesNotOpposite, 6061),
        (E::OracleNotTrading, 6062),
        (E::OracleStale, 6063),
        (E::OracleConfidenceTooWide, 6064),
        (E::InvalidTokenProgram, 6065),
        (E::InvalidTokenAccount, 6066),
        (E::TokenMintMismatch, 6067),
        (E::VaultAuthorityMismatch, 6068),
        (E::InsufficientVaultBalance, 6069),
        (E::LiquidationHalted, 6070),
        (E::MissingLegOracle, 6071),
        (E::LegMarketMismatch, 6072),
        (E::UncoveredBadDebt, 6073),
        (E::NoShortfall, 6074),
        (E::InsuranceFloorBreach, 6075),
        (E::InsufficientInsurance, 6076),
        (E::Insolvent, 6077),
        (E::PerUserCapExceeded, 6078),
        (E::GlobalOiCapExceeded, 6079),
        (E::NewOrdersPaused, 6080),
        (E::InvalidAccount, 6081),
        (E::OrderExpired, 6082),
        (E::LimitPriceViolated, 6083),
        (E::MockOracleForbiddenInProd, 6084),
        (E::VictimNotRegistered, 6085),
        (E::MintMismatch, 6086),
        (E::SelfMatch, 6087),
        (E::OiReconcileExceedsCap, 6088),
        (E::AggregatorUnavailable, 6089),
        (E::InvalidSwapRoute, 6090),
        (E::StaleCollateralValuation, 6091),
        (E::LedgerCounterUnderflow, 6092),
        (E::SelfTransfer, 6093),
        (E::TransferNotConserved, 6094),
        (E::PositionMarketMissing, 6095),
        (E::PublishedPriceOutOfBounds, 6096),
        (E::PublishTimeOutOfBounds, 6097),
        (E::FundingMarkImplausible, 6098),
        (E::LegacyOpenPositionDisabled, 6099),
        (E::InvalidAuthorityRole, 6100),
        (E::InvalidAuthority, 6101),
        (E::AgentExpiryInvalid, 6102),
        (E::AgentKeyInvalid, 6103),
        (E::AgentRetired, 6104),
        (E::AdlKeyNotSet, 6105),
        (E::AgentIsRoleKey, 6106),
    ];
    pinned(include_str!("../../errors.rs"), "VegaError", pins);
}

#[test]
fn settlement_error_codes_are_pinned() {
    use crate::errors::SettlementError as E;
    let pins = [
        (E::UnauthorizedSubmitter, 9100),
        (E::UnsupportedDomain, 9101),
        (E::UnauthorizedRole, 9102),
        (E::NoPendingRole, 9103),
        (E::RouteRetired, 9104),
        (E::SwoonUnsupported, 9105),
        (E::StaleProposal, 9106),
        (E::SettlementBinding, 9107),
        (E::PendingGainSlotsFull, 9108),
        (E::NotQueueHead, 9109),
        (E::NoFreeUsdaf, 9110),
        (E::SolvencyFloor, 9111),
        (E::CustodyMismatch, 9112),
        (E::InvalidMarketListing, 9113),
        (E::PayoutPending, 9114),
        (E::LiquidityBinding, 9115),
        (E::DebtAccountsMismatch, 9116),
        (E::DebtOutstanding, 9117),
        (E::InvalidBorrowConsent, 9118),
        (E::RepayMismatch, 9119),
        (E::NotUpgradeAuthority, 9120),
        (E::AuthorityUnchanged, 9121),
        (E::AuthorityRoleConflict, 9122),
        (E::TraderAccountIndexAboveCap, 9123),
        (E::TraderAccountCapNotIncreased, 9124),
        (E::TraderAccountCapAboveMax, 9125),
        (E::NotPauseAuthority, 9126),
        (E::TraderAccountCapUnchanged, 9127),
        (E::TraderAccountCapZero, 9128),
        (E::FeeWalletInvalid, 9129),
        (E::FeeWalletUnchanged, 9130),
        (E::FeeTransferMismatch, 9131),
        (E::RoleRetired, 9132),
        (E::FeeWalletMismatch, 9133),
        (E::NoHeldFees, 9134),
    ];
    pinned(include_str!("../../errors.rs"), "SettlementError", pins);
}

#[test]
fn collateral_error_codes_are_pinned() {
    use crate::errors::CollateralError as E;
    let pins = [
        (E::AssetNotActive, 9200),
        (E::InvalidStatusTransition, 9201),
        (E::AssetNotDisabled, 9202),
        (E::AssetStillHeld, 9203),
        (E::InvalidCollateralParams, 9204),
        (E::InvalidMint, 9205),
        (E::InvalidMintDecimals, 9206),
        (E::UnsupportedTokenProgram, 9207),
        (E::FreezeAuthorityMismatch, 9208),
        (E::OracleOwnerNotAllowed, 9209),
        (E::OracleBinding, 9210),
        (E::DepositCapExceeded, 9211),
        (E::AccountCapExceeded, 9212),
        (E::InsufficientCollateral, 9213),
        (E::CollateralLockedByLoss, 9214),
        (E::SettlementAssetRoute, 9215),
        (E::CollateralBinding, 9216),
        (E::InsufficientTokenBalance, 9217),
        (E::CollateralSetIncomplete, 9218),
        (E::TooManyCollateralMints, 9219),
        (E::RateSourceInvalid, 9220),
        (E::RateGuardInvalid, 9221),
        (E::ThresholdInvalid, 9222),
    ];
    pinned(include_str!("../../errors.rs"), "CollateralError", pins);
}

#[test]
fn credit_line_error_codes_are_pinned() {
    use crate::errors::CreditLineError as E;
    let pins = [
        (E::NoConsent, 9300),
        (E::ConsentExpired, 9301),
        (E::NothingToReserve, 9302),
        (E::ReleaseBelowFloor, 9303),
        (E::ReleaseFailsMargin, 9304),
        (E::CreditLineMismatch, 9305),
        (E::PriceUnavailable, 9306),
        (E::InvalidCreditLineSettings, 9307),
        (E::RecognitionWithBookLiquidation, 9308),
        (E::NothingToRelease, 9309),
        (E::ReserveStepTooSmall, 9310),
        (E::LinePoolMismatch, 9311),
        (E::RecognitionUnavailable, 9312),
        (E::ResizeNotNeeded, 9313),
        (E::ResizeAboveNeed, 9314),
        (E::BorrowLimitExceeded, 9315),
        (E::ResizeTakesBackingCash, 9316),
        (E::ResizeBelowTarget, 9317),
        (E::BorrowedCashLocked, 9318),
        (E::ResizeSigner, 9319),
        (E::BorrowAccountsMissing, 9320),
        (E::SelfFundedTrade, 9321),
    ];
    pinned(include_str!("../../errors.rs"), "CreditLineError", pins);
}

#[test]
fn collateral_auction_error_codes_are_pinned() {
    use crate::errors::CollateralAuctionError as E;
    let pins = [
        (E::SaleNotRequired, 9400),
        (E::SaleOrder, 9401),
        (E::LotAlreadyOpen, 9402),
        (E::AuctionPriceUnavailable, 9403),
        (E::SlippageExceeded, 9404),
        (E::WouldUnsecureDebt, 9405),
        (E::PostSaleHealth, 9406),
        (E::TriggerNotCleared, 9407),
        (E::CollateralLocked, 9408),
        (E::LiquidationActive, 9409),
        (E::NotFillable, 9410),
        (E::AccountFrozen, 9411),
        (E::NoLotToTakeOver, 9412),
        (E::PendingLossOpen, 9413),
    ];
    pinned(include_str!("../../errors.rs"), "CollateralAuctionError", pins);
}

#[test]
fn copy_error_codes_are_pinned() {
    use crate::errors::CopyError as E;
    let pins = [
        (E::InvalidCeiling, 9500),
        (E::NonPositiveEquity, 9501),
        (E::StaleEquity, 9502),
        (E::InvalidLot, 9503),
        (E::InvalidPrice, 9504),
        (E::NoPositionChange, 9505),
        (E::InvalidSide, 9506),
        (E::SliceAccounts, 9507),
        (E::FollowerBinding, 9508),
        (E::DuplicateSliceAccount, 9509),
        (E::FollowerIsParty, 9510),
        (E::LeaderDigest, 9511),
        (E::NoFollowers, 9512),
        (E::TooManyFollowers, 9513),
        (E::UnsupportedSlice, 9514),
        (E::RecordBinding, 9515),
        (E::ExposureMismatch, 9516),
        (E::TooManyLegs, 9517),
        (E::SliceBinding, 9518),
        (E::NoUncopiedFill, 9519),
        (E::BboInvalid, 9520),
        (E::SliceBand, 9521),
        (E::MakerOrder, 9522),
        (E::MakerIsLeader, 9523),
        (E::MakerReserve, 9524),
        (E::TooManyMakers, 9525),
        (E::DemandMismatch, 9526),
        (E::SliceSealed, 9527),
        (E::SliceNotSealed, 9528),
        (E::SliceMakerMoved, 9529),
        (E::FollowerAlreadyCopied, 9530),
        (E::FollowerIneligible, 9531),
        (E::AboveFairShare, 9532),
        (E::LegInvalid, 9533),
        (E::SliceOverCommitted, 9534),
        (E::PriceResidual, 9535),
        (E::SliceStillOpen, 9536),
        (E::StrategySide, 9537),
        (E::LeaderRunOrder, 9538),
        (E::SliceExpired, 9539),
        (E::SelfTrade, 9540),
        (E::RunOutOfOrder, 9541),
        (E::RunTableFull, 9542),
        (E::RunSuperseded, 9543),
    ];
    pinned(include_str!("../../errors.rs"), "CopyError", pins);
}

#[test]
fn strategy_error_codes_are_pinned() {
    use crate::errors::StrategyError as E;
    let pins = [
        (E::Binding, 9600),
        (E::InvalidTransition, 9601),
        (E::RoleKey, 9602),
        (E::NoMode, 9603),
        (E::FollowerCannotLead, 9604),
    ];
    pinned(include_str!("../../errors.rs"), "StrategyError", pins);
}

#[test]
fn compliance_error_codes_are_pinned() {
    use crate::errors::ComplianceError as E;
    let pins = [
        (E::Binding, 9700),
        (E::Unauthorized, 9701),
        (E::StatusUnchanged, 9702),
        (E::TraderAccountList, 9703),
        (E::WalletBlocked, 9704),
        (E::ReduceOnlyRequired, 9705),
        (E::DepositAboveOwed, 9706),
        (E::WithdrawalBlocked, 9707),
        (E::LeaderBlocked, 9708),
        (E::BuyerBlocked, 9709),
        (E::SellerBlocked, 9710),
        (E::RestrictionBinding, 9711),
        (E::WalletRestricted, 9712),
        (E::ApprovalMissing, 9713),
        (E::ApprovalLayout, 9714),
        (E::ApprovalSigner, 9715),
        (E::ApprovalMismatch, 9716),
        (E::ApprovalExpired, 9717),
        (E::ApprovalTooLong, 9718),
        (E::ApprovalNotTopLevel, 9719),
    ];
    pinned(include_str!("../../errors.rs"), "ComplianceError", pins);
}

#[test]
fn market_rules_error_codes_are_pinned() {
    use crate::errors::MarketRulesError as E;
    let pins = [
        (E::MarketHalted, 9800),
        (E::MarketReduceOnly, 9801),
        (E::StaleMarketRevision, 9802),
        (E::InvalidMarketRules, 9803),
        (E::InvalidMarketStatus, 9804),
        (E::MarketStatusUnchanged, 9805),
        (E::TooManyDesignatedMakers, 9806),
        (E::OffTickPrice, 9807),
        (E::OffLotSize, 9808),
        (E::BelowMinimumNotional, 9809),
        (E::AccountMarketCapExceeded, 9810),
        (E::MaintenanceRaiseNeedsRestrictedMarket, 9811),
        (E::GridChangeNeedsHaltedMarket, 9812),
        (E::MaintenanceRaiseStepAboveMax, 9813),
        (E::MaintenanceRaiseStepUnchanged, 9814),
        (E::MaintenanceRaiseWindowExceeded, 9815),
        (E::MarketRestrictedTooShort, 9816),
        (E::MarketChangeTimingInvalid, 9817),
        (E::MarketChangeTimingUnchanged, 9818),
        (E::MarketChangeConfigInvalid, 9819),
    ];
    pinned(include_str!("../../errors.rs"), "MarketRulesError", pins);
}

#[test]
fn liquidation_error_codes_are_pinned() {
    use crate::errors::LiquidationError as E;
    let pins = [
        (E::PriceInvalid, 9906),
        (E::QuotaExceeded, 9909),
        (E::PriceBound, 9911),
        (E::AdlOrder, 9914),
        (E::PolicyValueInvalid, 9942),
        (E::MarginInputsInvalid, 9946),
        (E::ZeroAmount, 9948),
        (E::FairShareExceeded, 9949),
        (E::SafetyDivergence, 9907),
        (E::InsuranceSurplusLocked, 9919),
        (E::RoundAccountMismatch, 9927),
        (E::NotLiquidationKey, 9930),
        (E::InsuranceNotReady, 9931),
        (E::InsuranceRequired, 9932),
        (E::MarketNotInPolicy, 9939),
        (E::PolicyRevisionStale, 9943),
        (E::WrongAuthority, 9944),
        (E::SnapshotPartOrder, 9954),
        (E::SnapshotMismatch, 9955),
        (E::SnapshotLocked, 9958),
        (E::SnapshotSettingsChanged, 9960),
        (E::LiquidationHold, 9961),
        (E::MarketOpenInterest, 9964),
        (E::MarketsNotVerified, 9965),
        (E::LegacyLiquidationClosed, 9966),
        (E::MarketNotCovered, 9967),
        (E::MarketActive, 9968),
        (E::PolicyDisabled, 9900),
        (E::StagePaused, 9901),
        (E::VictimHealthy, 9902),
        (E::EventOpen, 9903),
        (E::SessionClosed, 9905),
        (E::RoundNotReady, 9908),
        (E::LoanHealthy, 9922),
        (E::LoanHealthDisabled, 9923),
        (E::ThresholdUnset, 9924),
        (E::EventLocked, 9925),
        (E::NoLiquidationDemand, 9928),
        (E::DemandAccountsIncomplete, 9937),
        (E::EventMismatch, 9947),
        (E::DemandStale, 9950),
        (E::SnapshotIncomplete, 9951),
        (E::SnapshotExpired, 9952),
        (E::SnapshotPriceMoved, 9953),
        (E::FairShareOrder, 9957),
        (E::SnapshotPart2TooOld, 9963),
        (E::LineDrawUnavailable, 9969),
        (E::TargetNotReached, 9918),
        (E::LotsStillOpen, 9933),
        (E::WrongStage, 9904),
        (E::StageConditions, 9917),
        (E::LiquidationStagesIncomplete, 9970),
        (E::SnapshotReservationMismatch, 9971),
        (E::IsolatedOpensDisabled, 9972),
        (E::NothingToRepay, 9935),
        (E::RepayDisabled, 9936),
        (E::RepayDue, 9973),
        (E::CloseOrder, 9910),
        (E::SelfTrade, 9912),
        (E::TargetReached, 9920),
        (E::RoundExpired, 9926),
        (E::ExceedsRemaining, 9929),
        (E::MakerSnapshotRequired, 9956),
        (E::LotAccountMismatch, 9934),
        (E::ProceedsLocked, 9940),
        (E::SaleTargetMet, 9941),
        (E::LotListFull, 9945),
        (E::NothingToWriteOff, 9974),
        (E::DiscountNotBelowHaircut, 9975),
        (E::FillOverAccountLimit, 9976),
        (E::NoLockedProceeds, 9977),
        (E::CollateralSellable, 9978),
        (E::LotNotExpired, 9979),
        (E::AuctionsClosed, 9980),
        (E::EventCoverRequired, 9981),
        (E::MintSellableAgain, 9982),
        (E::NothingToRecover, 9983),
        (E::NothingToInsure, 9984),
        (E::InsuranceDisabled, 9916),
        (E::HandOffSalePending, 9985),
        (E::InsuranceVaultFrozen, 9986),
        (E::RecoveredLossPending, 9987),
        (E::AdlNotDue, 9913),
        (E::AdlIneligible, 9915),
        (E::LiquidationOrderExpired, 9988),
        (E::LiquidationOrderWrongEvent, 9989),
        (E::LiquidationOrderWrongRound, 9990),
        (E::LiquidationOrderWrongMarket, 9991),
        (E::LiquidationOrderPriceBound, 9992),
        (E::LiquidationOrderOverfill, 9993),
        (E::LiquidationOrderReplay, 9994),
        (E::LiquidationOrderSuperseded, 9995),
        (E::EscapeNotDue, 9938),
        (E::AdlCounterpartyInLiquidation, 9996),
    ];
    pinned(include_str!("../../errors.rs"), "LiquidationError", pins);
}

#[test]
fn liquidation_recovery_error_codes_are_pinned() {
    use crate::errors::LiquidationRecoveryError as E;
    let pins = [
        (E::LiquidationFeeOwed, 8400),
        (E::NothingToCollect, 8401),
        (E::FeeCollectPositionsOpen, 8402),
        (E::MintStillUnsellable, 8403),
        (E::NoBackedLoss, 8404),
        (E::BackingHoldActive, 8405),
        (E::RecoveredUnitsBacking, 8406),
        (E::SettlerKeyRequired, 8407),
        (E::EscapeDelayRequired, 8408),
        (E::IsolatedLossFirst, 8409),
        (E::NewCollateralMintLocked, 8410),
        (E::RecoveryReleased, 8411),
        (E::HeldClaimMismatch, 8412),
        (E::ClaimedUnitsHeld, 8413),
        (E::RestoredClaimsDue, 8414),
        (E::HeldEventOpen, 8415),
        (E::UnitsNotHeld, 8416),
        (E::HeldSaleOpen, 8417),
        (E::HeldSaleNotOpen, 8418),
        (E::HeldClaimSettled, 8419),
        (E::HeldClaimOwed, 8420),
        (E::HeldSaleQuantity, 8421),
        (E::HeldRecordsLeft, 8422),
        (E::ReleasedPositionOpen, 8423),
    ];
    pinned(include_str!("../../errors.rs"), "LiquidationRecoveryError", pins);
}

#[test]
fn default_insurance_error_codes_are_pinned() {
    use crate::errors::DefaultInsuranceError as E;
    let pins = [
        (E::NotDefault, 8200),
        (E::NoInsurance, 8201),
        (E::SnapshotDrift, 8202),
        (E::Progress, 8203),
    ];
    pinned(include_str!("../../errors.rs"), "DefaultInsuranceError", pins);
}

#[test]
fn book_liquidation_error_codes_are_pinned() {
    use crate::errors::BookLiquidationError as E;
    let pins = [
        (E::BookLiquidationDisabled, 8500),
        (E::VictimHealthy, 8501),
        (E::StopReached, 8502),
        (E::NotDesignatedMaker, 8503),
        (E::InvalidBookOrder, 8504),
        (E::OutsideLiquidationBand, 8505),
        (E::BeyondBankruptcy, 8506),
        (E::RoundLimit, 8507),
        (E::RoundTooEarly, 8508),
        (E::EventProgress, 8509),
        (E::InsuranceEventCap, 8510),
        (E::UnfundedFee, 8511),
        (E::UnresolvedDebt, 8512),
        (E::UnsupportedAccountBudget, 8513),
        (E::ActionUnsupported, 8514),
    ];
    pinned(include_str!("../../errors.rs"), "BookLiquidationError", pins);
}

#[test]
fn retired_insurance_error_codes_are_pinned() {
    use crate::errors::RetiredInsuranceError as E;
    let pins = [
        (E::NotMigratable, 8600),
        (E::Encoding, 8601),
        (E::CapRevision, 8602),
        (E::ShareBounds, 8603),
        (E::Attribution, 8604),
    ];
    pinned(include_str!("../../errors.rs"), "RetiredInsuranceError", pins);
}

#[test]
fn book_waterfall_error_codes_are_pinned() {
    use crate::errors::BookWaterfallError as E;
    let pins = [
        (E::Math, 8650),
        (E::InsuranceEventCap, 8651),
        (E::BeyondBankruptcy, 8652),
        (E::OutsideBand, 8653),
        (E::InvalidTier, 8654),
        (E::UnfundedFee, 8655),
        (E::LedgerInvariant, 8656),
        (E::InvalidMark, 8657),
        (E::InvalidQuantity, 8658),
        (E::InvalidShare, 8659),
        (E::InvalidAmount, 8660),
        (E::InsufficientCustody, 8661),
    ];
    pinned(include_str!("../../errors.rs"), "BookWaterfallError", pins);
}

#[test]
fn legacy_debt_error_codes_are_pinned() {
    use crate::errors::LegacyDebtError as E;
    let pins = [
        (E::HistoricalReceiptRequired, 8300),
    ];
    pinned(include_str!("../../errors.rs"), "LegacyDebtError", pins);
}

#[test]
fn retired_withdrawal_error_codes_are_pinned() {
    use crate::errors::RetiredWithdrawalError as E;
    let pins = [
        (E::PreparationStale, 8800),
        (E::ShapeOverCap, 8801),
        (E::DeficitUnavailable, 8802),
        (E::DeficitBootstrapNotFresh, 8803),
    ];
    pinned(include_str!("../../errors.rs"), "RetiredWithdrawalError", pins);
}

#[test]
fn debt_interest_error_codes_are_pinned() {
    use crate::errors::DebtInterestError as E;
    let pins = [
        (E::InterestTermsPending, 8900),
    ];
    pinned(include_str!("../../errors.rs"), "DebtInterestError", pins);
}

#[test]
fn settlement_rate_error_codes_are_pinned() {
    use crate::errors::SettlementRateError as E;
    let pins = [
        (E::SettlementRateUnavailable, 8000),
        (E::SettlementRateAlarm, 8001),
        (E::ShareConversion, 8002),
        (E::UnsplitBalance, 8003),
        (E::RateStateUnchanged, 8004),
    ];
    pinned(include_str!("../../errors.rs"), "SettlementRateError", pins);
}

#[test]
fn signed_order_error_codes_are_pinned() {
    use crate::instructions::settlement::auth::settle_order::SignedOrderError as E;
    let pins = [
        (E::ReduceOnlyViolation, 7400),
        (E::PostOnlyTookLiquidity, 7401),
        (E::LeverageAboveMarketMax, 7402),
        (E::MarginBelowMarketMin, 7403),
        (E::TriggerNotCrossed, 7404),
        (E::TriggerSourceUnsupported, 7405),
        (E::TriggerSourceMismatch, 7406),
        (E::TriggerOracleStale, 7407),
        (E::OverFill, 7408),
        (E::OrderTerminal, 7409),
        (E::FokPartial, 7410),
        (E::OrderRecordMismatch, 7411),
        (E::OcoAlreadyConsumed, 7412),
        (E::OcoAccountMissing, 7413),
        (E::OcoGroupMismatch, 7414),
        (E::SelfMatch, 7415),
        (E::NonceBelowWatermark, 7416),
        (E::MarketMismatch, 7417),
        (E::FillInconsistent, 7418),
        (E::SidesNotOpposite, 7419),
        (E::LimitPriceViolation, 7420),
        (E::InvalidSettlementVersion, 7421),
        (E::NonMonotonicWatermark, 7422),
        (E::ArithmeticOverflow, 7423),
        (E::FillReplay, 7424),
        (E::AccountIndexMismatch, 7425),
        (E::FollowerOrderNotReduceOnly, 7426),
        (E::IocLifetimeTooLong, 7427),
        (E::TooManyGroupLegs, 7428),
    ];
    pinned(include_str!("../../instructions/settlement/auth/settle_order.rs"), "SignedOrderError", pins);
}

#[test]
fn order_error_codes_are_pinned() {
    use crate::instructions::settlement::auth::order::OrderError as E;
    let pins = [
        (E::InvalidSide, 7300),
        (E::InvalidOrderType, 7301),
        (E::InvalidTimeInForce, 7302),
        (E::InvalidMarginMode, 7303),
        (E::InvalidMarketSymbol, 7304),
        (E::ZeroSize, 7305),
        (E::MissingLimitPrice, 7306),
        (E::UnexpectedLimitPrice, 7307),
        (E::MissingTriggerPrice, 7308),
        (E::UnexpectedTriggerPrice, 7309),
        (E::TriggerDirectionInvalid, 7310),
        (E::InvalidTriggerSource, 7311),
        (E::InvalidTriggerDirection, 7312),
        (E::InvalidTriggerMaxAge, 7313),
        (E::UnexpectedTriggerFields, 7314),
        (E::PostOnlyInvalid, 7315),
        (E::ReducePostConflict, 7316),
        (E::PostOnlyOnMarket, 7317),
        (E::MarginSizingConflict, 7318),
        (E::LeverageOutOfBounds, 7319),
        (E::InitialMarginOutOfBounds, 7320),
        (E::InitialMarginRequiresIsolated, 7321),
        (E::OrderExpired, 7322),
        (E::MissingExpiry, 7323),
        (E::ZeroNonce, 7324),
        (E::NotionalOverflow, 7325),
        (E::OcoRequiresClientId, 7326),
        (E::MissingClientOrderId, 7327),
        (E::MissingWorstPrice, 7328),
    ];
    pinned(include_str!("../../instructions/settlement/auth/order.rs"), "OrderError", pins);
}

#[test]
fn debt_domain_control_error_codes_are_pinned() {
    use crate::instructions::admin::clearing_funding_debt_domain_controls::DebtDomainControlError as E;
    let pins = [
        (E::ActivationDisabled, 7900),
        (E::CensusRequired, 7901),
    ];
    pinned(include_str!("../../instructions/admin/clearing_funding_debt_domain_controls.rs"), "DebtDomainControlError", pins);
}

#[test]
fn funding_admission_error_codes_are_pinned() {
    use crate::instructions::admin::clearing_funding_state::FundingAdmissionError as E;
    let pins = [
        (E::Binding, 7800),
        (E::Interval, 7801),
        (E::Obligations, 7802),
    ];
    pinned(include_str!("../../instructions/admin/clearing_funding_state.rs"), "FundingAdmissionError", pins);
}

#[test]
fn copy_mandate_error_codes_are_pinned() {
    use crate::instructions::copy::copy_mandate::CopyMandateError as E;
    let pins = [
        (E::Binding, 9000),
        (E::Domain, 9001),
        (E::Version, 9002),
        (E::AccountIndex, 9003),
        (E::SelfCopy, 9004),
        (E::NoMarkets, 9005),
        (E::Tolerance, 9006),
        (E::Limits, 9007),
        (E::Expiry, 9008),
        (E::ActiveTermsLocked, 9009),
        (E::AlreadyRevoked, 9010),
        (E::AboveCeiling, 9011),
        (E::RevokeVersion, 9012),
        (E::StrategyNotLive, 9013),
        (E::StrategyMode, 9014),
        (E::StrategyVersion, 9015),
        (E::FollowerIsStrategy, 9016),
        (E::FollowerAccountBound, 9017),
        (E::FollowerNotFlat, 9018),
        (E::FollowerPortfolioUnsupported, 9019),
        (E::MandateStillActive, 9020),
    ];
    pinned(include_str!("../../instructions/copy/copy_mandate.rs"), "CopyMandateError", pins);
}

#[test]
fn clearing_deposit_error_codes_are_pinned() {
    use crate::clearing_state::ClearingDepositError as E;
    let pins = [
        (E::Version, 7000),
        (E::Binding, 7001),
        (E::LegacyHistory, 7002),
        (E::CanonicalQuote, 7003),
    ];
    pinned(include_str!("../../clearing_state.rs"), "ClearingDepositError", pins);
}

#[test]
fn accounting_version_error_codes_are_pinned() {
    use crate::accounting_version::AccountingVersionError as E;
    let pins = [
        (E::Version, 7100),
        (E::InvalidState, 7101),
    ];
    pinned(include_str!("../../accounting_version.rs"), "AccountingVersionError", pins);
}

#[test]
fn clearing_error_codes_are_pinned() {
    use crate::clearing_core::ClearingError as E;
    let pins = [
        (E::Binding, 7200),
        (E::Unsupported, 7201),
        (E::Capacity, 7202),
        (E::Replay, 7203),
        (E::Dependencies, 7204),
        (E::Health, 7205),
        (E::Parent, 7206),
        (E::OcoConsumed, 7207),
        (E::ClientIdentity, 7208),
        (E::HistoryRetired, 7209),
        (E::ModeMismatch, 7210),
        (E::IsolatedDefault, 7211),
        (E::IsolatedPositionRequired, 7212),
        (E::LaunchMaximumExceeded, 7213),
        (E::OrderLifetimeTooLong, 7214),
        (E::OcoExpiryMismatch, 7215),
    ];
    pinned(include_str!("../../clearing_core.rs"), "ClearingError", pins);
}
