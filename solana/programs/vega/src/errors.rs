//! Vega program errors.
//!
//! Every error enum compiled into the program has its own code range, so a
//! code names exactly one error. Codes are append-only: never reorder, rename
//! or reuse a variant. Enums of removed routes stay declared here as
//! retired, so their codes are never reused.
//!
//! | Codes     | Enum                     | Where                                              |
//! |-----------|--------------------------|----------------------------------------------------|
//! | 6000-6106 | `VegaError`              | here (Anchor's default offset)                     |
//! | 7000-7099 | `ClearingDepositError`   | `clearing_state.rs`                                |
//! | 7100-7199 | `AccountingVersionError` | `accounting_version.rs`                            |
//! | 7200-7299 | `ClearingError`          | `clearing_core.rs`                                 |
//! | 7300-7399 | `OrderError`             | `order.rs` (signed-order validation)               |
//! | 7400-7499 | `SignedOrderError`       | `settle_order.rs` (signed-order settlement)        |
//! | 7800-7899 | `FundingAdmissionError`  | `instructions/admin/clearing_funding_state.rs`     |
//! | 7900-7999 | `DebtDomainControlError` | `clearing_funding_debt_domain_controls.rs`         |
//! | 8000-8099 | `SettlementRateError`    | here (the sUSDaf settlement rate)                  |
//! | 8200-8299 | `DefaultInsuranceError`  | here (retired, reserved)                           |
//! | 8300-8399 | `LegacyDebtError`        | here (retired, reserved)                           |
//! | 8400-8499 | `LiquidationRecoveryError` | here (escape follow-ups, fee owed, recovery exits, held sale) |
//! | 8500-8599 | `BookLiquidationError`   | here (retired, reserved)                           |
//! | 8600-8649 | `RetiredInsuranceError`  | here (retired, reserved)                           |
//! | 8650-8699 | `BookWaterfallError`     | here (retired, reserved)                           |
//! | 8700-8799 | none                     | retired raw `Custom` codes; never returned, never reused |
//! | 8800-8899 | `RetiredWithdrawalError` | here (retired, reserved)                           |
//! | 8900-8999 | `DebtInterestError`      | here (retired, reserved)                           |
//! | 9000-9099 | `CopyMandateError`       | `instructions/copy/copy_mandate.rs`                |
//! | 9100-9199 | `SettlementError`        | here                                               |
//! | 9200-9299 | `CollateralError`        | here                                               |
//! | 9300-9399 | `CreditLineError`        | here                                               |
//! | 9400-9499 | `CollateralAuctionError` | here                                               |
//! | 9500-9599 | `CopyError`              | here                                               |
//! | 9600-9699 | `StrategyError`          | here                                               |
//! | 9700-9799 | `ComplianceError`        | here                                               |
//! | 9800-9899 | `MarketRulesError`       | here                                               |
//! | 9900-9999 | `LiquidationError`       | here (codes fixed by the liquidation design)       |
//!
//! vega-liquidity uses 10000-10999. `tests.rs` checks that no two ranges
//! overlap: update `error_enum_code_ranges_do_not_overlap` in the tests below
//! when appending a variant or adding an enum.

use anchor_lang::prelude::*;

#[error_code]
pub enum VegaError {
    #[msg("Unauthorized")]
    Unauthorized,
    #[msg("Protocol is paused")]
    Paused,
    #[msg("Amount must be greater than zero")]
    ZeroAmount,
    #[msg("Insufficient margin")]
    InsufficientMargin,
    #[msg("Max open interest exceeded")]
    MaxOiExceeded,
    #[msg("Invalid side")]
    InvalidSide,
    #[msg("Position not found")]
    PositionNotFound,
    #[msg("Max positions reached")]
    MaxPositionsReached,
    #[msg("Market not active")]
    MarketNotActive,
    #[msg("Slippage exceeded")]
    SlippageExceeded,
    #[msg("Position is healthy, cannot liquidate")]
    PositionHealthy,
    #[msg("Invalid oracle")]
    InvalidOracle,
    #[msg("Math overflow")]
    MathOverflow,
    #[msg("Funding not ready")]
    FundingNotReady,
    #[msg("Market full")]
    MarketFull,
    #[msg("Invalid leverage")]
    InvalidLeverage,
    #[msg("Order too small")]
    OrderTooSmall,
    #[msg("Max total OI exceeded")]
    MaxTotalOiExceeded,
    #[msg("Missing CPI accounts for Swoon integration")]
    MissingCpiAccounts,
    #[msg("Swoon CPI call failed")]
    SwoonCpiFailed,
    // ── cross-margin collateral ──
    #[msg("Collateral mint not enabled")]
    CollateralNotEnabled,
    #[msg("Collateral config mismatch")]
    CollateralMismatch,
    #[msg("Max collateral balances reached")]
    MaxCollateralReached,
    #[msg("Collateral balance not found")]
    CollateralNotFound,
    #[msg("Insufficient collateral")]
    InsufficientCollateral,
    #[msg("Portfolio account is healthy, cannot liquidate")]
    PortfolioHealthy,
    #[msg("Invalid haircut (must be <= 10000 bps)")]
    InvalidHaircut,
    #[msg("Invalid yield index")]
    InvalidYieldIndex,
    #[msg("Redemption disabled or reserve program unset")]
    RedemptionUnavailable,
    // ── retired: cross-chain / tiered on-ramp ──
    #[msg("Invalid collateral tier")]
    InvalidTier,
    #[msg("Tier-2 alts must atomic-swap to a tier-1 asset before minting; cannot mint into the reserve directly")]
    Tier2DirectMintForbidden,
    #[msg("This instruction requires a tier-1 (major) collateral config")]
    NotTier1,
    #[msg("This instruction requires a tier-2 (alt) collateral config")]
    NotTier2,
    #[msg("Swap slippage exceeded max_slippage_bps vs the oracle-implied quote")]
    SwapSlippageExceeded,
    #[msg("Oracle sanity check failed (quote deviates from oracle beyond tolerance)")]
    OracleSanityFailed,
    #[msg("Cross-chain burn attestation is required and was not present")]
    AttestationRequired,
    #[msg("Attestation already consumed (double-mint prevented)")]
    AttestationAlreadyConsumed,
    #[msg("Attestation parameters mismatch (mint/chain/nonce/amount)")]
    AttestationMismatch,
    #[msg("Real cryptographic cross-chain verifier is required but not wired (stub)")]
    RealVerifierRequired,
    #[msg("Unauthorized attestor")]
    UnauthorizedAttestor,
    #[msg("Reserve 1:1 backing invariant violated")]
    ReserveInvariantViolation,
    #[msg("Withdrawal exceeds the liquid tranche; queued against the liquidity ladder (rejected on devnet)")]
    WithdrawalExceedsLiquidTranche,
    #[msg("Governance timelock for this whitelist change has not elapsed")]
    TimelockNotElapsed,
    #[msg("No pending whitelist change to commit")]
    NoPendingChange,
    #[msg("Mint/amount mismatch with reserve ledger")]
    ReserveMintMismatch,
    // ── retired: alt-*AF native mint + concentration cap ──
    #[msg("Alt-*AF haircut below the enforced minimum (>= 2500 bps required)")]
    AltAfHaircutTooLow,
    #[msg("This instruction requires a tier-2-native alt-*AF collateral config (XRPAF/HYPEAF/TRXAF/DOGEAF)")]
    NotAltAf,
    #[msg("Deposit/contribution exceeds the alt-*AF concentration cap")]
    ConcentrationCapExceeded,
    // ── agent delegation and oracle reads ──
    #[msg("An agent may never be granted withdraw authority")]
    AgentWithdrawForbidden,
    #[msg("Agent permission bitmask is missing the required trade bit")]
    AgentPermissionMissing,
    #[msg("Agent authorization has been revoked / is inactive")]
    AgentRevoked,
    #[msg("Agent authorization trader does not match the order trader")]
    AgentTraderMismatch,
    #[msg("Agent authorization key does not match the order agent")]
    AgentMismatch,
    #[msg("Agent authorization has expired")]
    AgentExpired,
    #[msg("Order nonce is not greater than the agent nonce floor (replay)")]
    AgentNonceReplay,
    #[msg("Required agent signature was not present in the Ed25519 precompile")]
    AgentSignatureMissing,
    #[msg("Ed25519 precompile instruction is malformed or missing")]
    Ed25519MalformedInstruction,
    #[msg("Invalid order type")]
    InvalidOrderType,
    #[msg("Invalid time-in-force")]
    InvalidTimeInForce,
    #[msg("Settlement fill is inconsistent (market/side/price/size mismatch)")]
    FillInconsistent,
    #[msg("Settlement batch is empty")]
    EmptyBatch,
    #[msg("Maker and taker must be on opposite sides")]
    SidesNotOpposite,
    /// No longer returned: vega-oracle feeds have no trading status; a feed
    /// that stops publishing reads as stale. Kept so later codes keep their
    /// numbers.
    #[msg("Pyth oracle is not in Trading status")]
    OracleNotTrading,
    #[msg("Pyth oracle price is stale")]
    OracleStale,
    #[msg("Pyth oracle confidence interval is too wide")]
    OracleConfidenceTooWide,
    // ── SPL token movement for the Vega vault ──
    #[msg("Provided token program is not a recognized SPL Token program")]
    InvalidTokenProgram,
    #[msg("Token account data is malformed or too short")]
    InvalidTokenAccount,
    #[msg("Token account mint does not match the vault/collateral mint")]
    TokenMintMismatch,
    #[msg("Vault token account is not owned by the vault authority PDA")]
    VaultAuthorityMismatch,
    #[msg("Vault token balance is insufficient for the requested withdrawal")]
    InsufficientVaultBalance,
    // ── liquidation risk checks ──
    #[msg("Oracle circuit-breaker tripped — liquidation halted on a stale/wide-confidence oracle")]
    LiquidationHalted,
    #[msg("Portfolio liquidation requires a (oracle, market) account pair per non-passed position leg")]
    MissingLegOracle,
    #[msg("Provided leg market account does not match the position's market")]
    LegMarketMismatch,
    #[msg(
        "Liquidation bad-debt shortfall could not be fully socialized via insurance + ADL"
    )]
    UncoveredBadDebt,
    #[msg("No outstanding liquidation shortfall to socialize via ADL")]
    NoShortfall,
    // ── insurance, global caps and the soft pause ──
    #[msg("Insurance withdrawal would drop the balance below the reserve floor")]
    InsuranceFloorBreach,
    #[msg("Insufficient insurance balance for the requested withdrawal")]
    InsufficientInsurance,
    #[msg("Protocol is insolvent — insurance_balance < cumulative_shortfall")]
    Insolvent,
    #[msg("Per-user notional cap exceeded")]
    PerUserCapExceeded,
    #[msg("Global open-interest cap exceeded")]
    GlobalOiCapExceeded,
    #[msg("New orders/position increases are paused (soft kill-switch active)")]
    NewOrdersPaused,
    #[msg("Account data is malformed or too small to validate")]
    InvalidAccount,
    // ── Order expiry, limit-price, mock-oracle and ADL-victim checks ──
    #[msg("Signed order has expired (now > order.expiry)")]
    OrderExpired,
    #[msg("Fill price violates the signed limit order's price bound")]
    LimitPriceViolated,
    #[msg("Mock (non-Pyth) oracle is forbidden for production markets")]
    MockOracleForbiddenInProd,
    #[msg("ADL victim account is not the canonical trader PDA for its owner")]
    VictimNotRegistered,
    // ── Collateral mint must match the vault ledger (add_margin/total_locked symmetry) ──
    #[msg("Collateral config mint does not match the vault ledger mint")]
    MintMismatch,
    // ── Open-interest accounting ──
    // Appended at the END of the enum on purpose: Anchor derives error codes
    // from ordinal position, so inserting mid-enum would silently renumber
    // every following variant and break clients decoding existing codes.
    #[msg("Self-match: maker and taker are the same trader")]
    SelfMatch,
    #[msg("OI reconciliation target exceeds the market's max_oi_per_side")]
    OiReconcileExceedsCap,
    // ── Tier-2 deposits may call only the one approved aggregator program.
    // Appended at the END for the same ordinal-stability reason as above.
    #[msg("Aggregator program is unset or does not match the approved program")]
    AggregatorUnavailable,
    #[msg("Swap route account does not match the collateral config's swap_route")]
    InvalidSwapRoute,
    // ── Cached collateral valuation too old to authorize NEW risk.
    // Appended at the END for the same ordinal-stability reason as above.
    #[msg("Cached collateral valuation is stale or unset")]
    StaleCollateralValuation,
    // ── Invariant-counter underflow. Appended at the END for the same
    // ordinal-stability reason as above.
    //
    // These counters (vault.total_locked, market.oi_long/oi_short,
    // vega_state.current_total_oi, trader.total_margin_used) are SECURITY
    // invariants, not telemetry. A release larger than the recorded lock means
    // the ledger is already inconsistent. Saturating to zero commits a lower
    // counter and makes collateral that is not actually free look free, which
    // is exactly how phantom collateral appears. Fail the tx
    // instead and let `reconcile_vault_ledger` / `reconcile_market_oi` be the
    // deliberate admin recovery path.
    #[msg(
        "Ledger counter underflow: release exceeds recorded lock/OI — ledger drift, run reconcile"
    )]
    LedgerCounterUnderflow,
    // ── transfer_collateral. Appended at the END for the same
    // ordinal-stability reason as above: Anchor derives error codes from
    // ordinal position, so inserting mid-enum silently renumbers every
    // following variant and breaks clients decoding existing codes.
    #[msg("Cannot send collateral to yourself")]
    SelfTransfer,
    #[msg("Transfer conservation violated: debit and credit must be exactly equal")]
    TransferNotConserved,
    // ── Real-time valuation (a falling-price scenario). Appended
    // at the END for the same ordinal-stability reason as above.
    //
    // A position whose PerpMarket+oracle was not supplied cannot be marked, and
    // an unmarked position is a LOSS WE CANNOT SEE. Unmatched COLLATERAL is
    // valued at 0 (conservative — understates sendable), but an unmatched
    // POSITION must be fatal: otherwise a caller inflates their sendable
    // balance simply by omitting the market of a losing position.
    #[msg("Open position's market/oracle was not supplied; cannot mark PnL at live price")]
    PositionMarketMissing,
    // ── Authority-published oracle (the since-removed
    // `set_oracle_price`). Appended at the END for the same ordinal-stability
    // reason as above: Anchor derives error codes from ordinal position.
    /// No longer returned: Vega no longer publishes prices (they come from
    /// vega-oracle feeds). Kept so later codes keep their numbers.
    #[msg("Published price is outside the allowed sanity band")]
    PublishedPriceOutOfBounds,
    /// No longer returned, as `PublishedPriceOutOfBounds`.
    #[msg("Published price timestamp is too far in the past or future")]
    PublishTimeOutOfBounds,
    // ── Funding mark sanity bound. Appended at the END for the
    // same ordinal-stability reason as above: Anchor derives error codes from
    // ordinal position, so inserting mid-enum silently renumbers every
    // following variant and breaks clients decoding existing codes.
    //
    // WHY A DEDICATED VARIANT. The retired funding-premium computation
    // divided by the index, so a mark on a different SCALE yielded a
    // near-±100% premium that its rate clamp turned into a plausible
    // ±10 bps. A mark on the wrong scale (for example a reserve ratio near
    // 1.37 against an index near 63,500) would then pay the clamp every
    // period while looking normal, because -10 bps is an ordinary rate.
    // Folding this into a generic error would hide that case: a distinct
    // code is what makes it searchable in keeper logs and unmistakable when
    // investigating. No current instruction returns it, and the paragraph
    // below describes the retired path; the code stays reserved for ordinals.
    //
    // FAIL-CLOSED BY DESIGN, the same rule as the oracle circuit breaker
    // (stale price or wide confidence band): when a price input is untrustworthy this
    // program HALTS rather than proceeding on a bad number. Funding accrual
    // stopping on one market is cheap and visible within a period; garbage
    // funding at the clamp moves real money hourly and is not cleanly
    // reversible once traders open and close against it.
    #[msg("Funding mark is not on the same scale as the index (units error) — funding halted")]
    FundingMarkImplausible,
    // ── Retired legacy-route errors. Appended at the
    // END to preserve every existing Anchor error ordinal.
    #[msg("Legacy open_position is disabled; submit orders through the sequencer/CLOB")]
    LegacyOpenPositionDisabled,
    // ── Authority role split. Appended at the END to preserve
    // every existing Anchor error ordinal.
    #[msg("Unknown authority role")]
    InvalidAuthorityRole,
    #[msg("Config authority cannot be set to the default pubkey")]
    InvalidAuthority,
    // ── Agent sessions. Appended at the END to preserve every existing
    // Anchor error ordinal.
    #[msg("Agent expiry must be in the future and at most the maximum session length from now")]
    AgentExpiryInvalid,
    #[msg("Agent key may be neither the default key nor the trader's own wallet")]
    AgentKeyInvalid,
    #[msg("Agent key was revoked and is retired for good; authorise a fresh key")]
    AgentRetired,
    // ── Role keys and market listing. Appended at the END to preserve every
    // existing Anchor error ordinal.
    #[msg("No ADL key has accepted the role; a market cannot be listed before the funding crank can run")]
    AdlKeyNotSet,
    #[msg("Agent key is a protocol role key or a pending role proposal; authorise a separate session key")]
    AgentIsRoleKey,
}

/// Settlement submission, role rotation and root-domain errors.
#[error_code(offset = 9100)]
pub enum SettlementError {
    #[msg("Settlement submitter is not the configured settler")]
    UnauthorizedSubmitter,
    /// No longer returned: `initialize_vega` takes no domain argument (every
    /// root is created in the funding domain). Kept so later codes keep
    /// their numbers.
    #[msg("Retired: only the funding accounting domain (2) can be initialised")]
    UnsupportedDomain,
    #[msg("Signer is not the pending role key")]
    UnauthorizedRole,
    #[msg("No pending role key to accept")]
    NoPendingRole,
    /// No longer returned: the retired settlement routes were deleted, so a
    /// call to one fails as an unknown instruction. Kept so later codes keep
    /// their numbers.
    #[msg("This settlement route is retired; use settle_funding_fill")]
    RouteRetired,
    /// No longer returned: `initialize_vega` takes no external-hub arguments. Kept
    /// so later codes keep their numbers.
    #[msg("Retired: a funding-domain root cannot reference the Swoon hub or program")]
    SwoonUnsupported,
    #[msg("The pending role was proposed by a config authority that has since changed")]
    StaleProposal,
    #[msg("Settlement account or ledger does not match the pool, trader or epoch")]
    SettlementBinding,
    /// No longer returned: a gain beyond the slot limit waits in the
    /// account's overflow instead. Kept so later codes keep their numbers.
    #[msg("The trader already holds the maximum number of pending gains")]
    PendingGainSlotsFull,
    #[msg("The account does not hold the head of the pending-gain queue")]
    NotQueueHead,
    #[msg("No free USDaf is available to pay the head of the pending-gain queue")]
    NoFreeUsdaf,
    #[msg("Withdrawal would leave USDaf claims without custody backing")]
    SolvencyFloor,
    #[msg("Vault token balance does not match the custody ledger")]
    CustodyMismatch,
    #[msg("Invalid market listing parameter")]
    InvalidMarketListing,
    /// Retired with the fee treasury (fees go straight to the fee wallet).
    /// Kept so later codes keep their numbers.
    #[msg("Retired: a treasury payout was pending")]
    PayoutPending,
    #[msg("Debt-pool account does not match the vega-liquidity program, config, pool, vault or borrow record")]
    LiquidityBinding,
    #[msg("The debt-pool accounts are not exactly those the traders' debt markers require")]
    DebtAccountsMismatch,
    /// Retired: only the removed `sync_debt_marker` used it. Kept so the
    /// codes after it keep their numbers (append-only).
    #[msg("The trader still owes the debt pool, so the debt marker stays")]
    DebtOutstanding,
    #[msg("Borrow consent needs a positive authorized limit and an expiry of 0 or in the future")]
    InvalidBorrowConsent,
    #[msg("Repaying the debt pool from the deposit did not move exactly the planned amount")]
    RepayMismatch,
    #[msg("Signer is not the Vega program's upgrade authority")]
    NotUpgradeAuthority,
    #[msg("The proposed config authority is already the config authority")]
    AuthorityUnchanged,
    #[msg("The config authority, settler, ADL, compliance and pause keys must all be different")]
    AuthorityRoleConflict,
    #[msg("Trader account index is at or above the protocol config's trader-account cap")]
    TraderAccountIndexAboveCap,
    /// No longer returned: the cap may now be lowered as well as raised
    /// (`TraderAccountCapUnchanged` and `TraderAccountCapZero` refuse the
    /// values that are not a change). Kept so later codes keep their numbers.
    #[msg("Retired: the trader-account cap may now be raised or lowered")]
    TraderAccountCapNotIncreased,
    #[msg("The new trader-account cap is above the program's maximum")]
    TraderAccountCapAboveMax,
    #[msg("Signer is neither the pause key nor the config authority")]
    NotPauseAuthority,
    #[msg("The new trader-account cap equals the current one")]
    TraderAccountCapUnchanged,
    #[msg("The trader-account cap must be at least 1")]
    TraderAccountCapZero,
    #[msg("The fee wallet must be an initialised, unfrozen classic SPL Token account of the settlement mint, not owned by a Vega or vega-liquidity authority, nor a protocol vault")]
    FeeWalletInvalid,
    #[msg("The new fee wallet equals the current one")]
    FeeWalletUnchanged,
    #[msg("The fee transfer did not move exactly the fee amount")]
    FeeTransferMismatch,
    /// No longer returned: the retired treasury and compliance roles were
    /// removed from `Role`, so no instruction can name them. Kept so later
    /// codes keep their numbers.
    #[msg("Retired: that role was removed")]
    RoleRetired,
    #[msg("The fee wallet account is not the protocol config's fee wallet")]
    FeeWalletMismatch,
    #[msg("No fees are held")]
    NoHeldFees,
}

/// Collateral registry and non-USDaf custody errors. Append-only.
#[error_code(offset = 9200)]
pub enum CollateralError {
    #[msg("The collateral asset is not active, so it takes no deposits")]
    AssetNotActive,
    #[msg("That collateral status change is not allowed")]
    InvalidStatusTransition,
    #[msg("Only a disabled collateral asset can be removed")]
    AssetNotDisabled,
    #[msg("The collateral asset still has deposits or tokens in its vault")]
    AssetStillHeld,
    #[msg("Invalid collateral asset parameter")]
    InvalidCollateralParams,
    #[msg("Not an initialised classic SPL Token mint")]
    InvalidMint,
    #[msg("Mint decimals are not supported or do not match the registry entry")]
    InvalidMintDecimals,
    #[msg("Only the classic SPL Token program is supported for collateral")]
    UnsupportedTokenProgram,
    #[msg("The mint's freeze authority is not the registry entry's expected key")]
    FreezeAuthorityMismatch,
    #[msg("The price account's owner program is not allowed")]
    OracleOwnerNotAllowed,
    #[msg("The price account does not match the registry entry")]
    OracleBinding,
    #[msg("The deposit would exceed the collateral asset's deposit cap")]
    DepositCapExceeded,
    #[msg("The deposit would exceed the per-account cap")]
    AccountCapExceeded,
    #[msg("The trader does not hold that much of this collateral")]
    InsufficientCollateral,
    #[msg("Collateral cannot be withdrawn while the trader has an uncovered loss")]
    CollateralLockedByLoss,
    #[msg("USDaf moves through the pooled USDaf deposit and withdrawal, not this route")]
    SettlementAssetRoute,
    #[msg("Collateral account does not match the root, pool, trader, mint or vault")]
    CollateralBinding,
    #[msg("The source token account holds less than the deposit amount")]
    InsufficientTokenBalance,
    #[msg("The collateral accounts are not exactly the trader's held tokens, in mint order")]
    CollateralSetIncomplete,
    #[msg("A trader account may hold at most eight distinct collateral tokens")]
    TooManyCollateralMints,
    #[msg("A rate source account (vault-rate collateral or the sUSDaf settlement rate) has the wrong key, owner, layout or mint")]
    RateSourceInvalid,
    #[msg("A rate guard value or anchor is out of bounds, or the rate was refreshed too early or on a clock behind")]
    RateGuardInvalid,
    #[msg("The liquidation threshold must be unset (0) or strictly above the borrow share (10,000 minus the haircut) and at most 10,000; the settlement entry takes none")]
    ThresholdInvalid,
}

/// Credit-line errors: the owner's consent, the settler's reservation and
/// release, and the line record Vega reads back after each change.
/// Append-only. A refusal by vega-liquidity itself (for example a limit below
/// what the line already uses) keeps vega-liquidity's own code.
#[error_code(offset = 9300)]
pub enum CreditLineError {
    #[msg("The trader has no borrow consent")]
    NoConsent,
    #[msg("The trader's borrow consent has expired")]
    ConsentExpired,
    #[msg("The target reservation is not above the current one")]
    NothingToReserve,
    #[msg("The release would leave less reserved than the uncovered pending loss needs")]
    ReleaseBelowFloor,
    #[msg("The release would leave the account below the release margin threshold")]
    ReleaseFailsMargin,
    #[msg("The line record does not hold what Vega asked vega-liquidity to write")]
    CreditLineMismatch,
    #[msg("A market or collateral price needed for the credit line cannot be used now")]
    PriceUnavailable,
    #[msg("Invalid credit-line setting: collateral recognition above 1 or reassessment health above 10,000 bps")]
    InvalidCreditLineSettings,
    /// Retired with the book liquidation it guarded; the code stays reserved.
    #[msg("Collateral recognition cannot be turned on while the pool's existing book liquidation is enabled")]
    RecognitionWithBookLiquidation,
    #[msg("The target reservation is not below the current one")]
    NothingToRelease,
    #[msg("The reservation increase is below the minimum reservation step")]
    ReserveStepTooSmall,
    #[msg("The credit line belongs to another cash pool")]
    LinePoolMismatch,
    #[msg("Collateral recognition cannot be turned on until margin readers check the line's cash pool")]
    RecognitionUnavailable,
    #[msg("No resize is needed: an increase while health is at or above its target, or a decrease while the debt is at or below the target")]
    ResizeNotNeeded,
    #[msg("The resize increase is larger than what restores the health target")]
    ResizeAboveNeed,
    #[msg("The debt, the reservation and this draw would exceed the borrow limit, or the withdrawal would leave the debt above it")]
    BorrowLimitExceeded,
    #[msg("The resize decrease is larger than the cash that can be repaid")]
    ResizeTakesBackingCash,
    #[msg("The resize decrease would take equity below initial margin with positions open, or repay more than the debt")]
    ResizeBelowTarget,
    #[msg("The USDaf withdrawal is above the trader's own cash: borrowed cash stays in Vega")]
    BorrowedCashLocked,
    #[msg("The signer may not resize the line for this reason, or an owner asked for an increase")]
    ResizeSigner,
    #[msg("A fill side needs a draw but the fill carries no borrow accounts")]
    BorrowAccountsMissing,
    #[msg("A fill that draws on the line trades between two accounts of the same wallet")]
    SelfFundedTrade,
}

/// Collateral sale by auction: opening, buying and cancelling a lot of a
/// trader's non-USDaf collateral, and the locks a lot puts on that
/// collateral. Append-only. A refusal by vega-liquidity itself (for example
/// a disabled auction market) keeps vega-liquidity's own code.
#[error_code(offset = 9400)]
pub enum CollateralAuctionError {
    #[msg("The trader's pending loss does not require a collateral sale")]
    SaleNotRequired,
    #[msg("A collateral of higher sale priority must be sold first")]
    SaleOrder,
    #[msg("A lot is already open for this trader and mint")]
    LotAlreadyOpen,
    #[msg("The collateral price cannot be used for the auction now")]
    AuctionPriceUnavailable,
    #[msg("The payment exceeds the buyer's maximum")]
    SlippageExceeded,
    #[msg("The sale would leave the trader's debt less secured")]
    WouldUnsecureDebt,
    #[msg("The trader's account fails the health check after the sale")]
    PostSaleHealth,
    #[msg("The condition that opened the lot still holds")]
    TriggerNotCleared,
    #[msg("The collateral is locked in an open lot or held for a repayment")]
    CollateralLocked,
    /// No longer raised: a liquidation lot is cancelled by the liquidation
    /// key's own rules (`check_liquidation_cancel`). Kept so 9409 is never
    /// reused.
    #[msg("A liquidation of this trader is in progress")]
    LiquidationActive,
    #[msg("The lot cannot cover its target at the current price")]
    NotFillable,
    // Reserved: not raised yet.
    #[msg("The trader's account is frozen")]
    AccountFrozen,
    // Reserved: not raised yet.
    #[msg("There is no open lot to take over")]
    NoLotToTakeOver,
    #[msg("A pending loss must be covered before a voluntary sale")]
    PendingLossOpen,
}

/// Copy settings, copy sizing and copy-slice errors. Append-only. Separate
/// from `CopyMandateError` (9000), which covers the terms an owner signs:
/// these cover protocol settings, fill-time sizing inputs and the accounts a
/// settler submits, which no owner chooses. A follower whose own mandate or
/// limits do not allow a copy is skipped with an event, not refused here.
/// 9300 is the credit line's (`CreditLineError`); 9400 the collateral
/// auction's (`CollateralAuctionError`).
#[error_code(offset = 9500)]
pub enum CopyError {
    #[msg("Invalid copy ceiling: a tolerance, spread or band above 10,000 bps, or a turnover limit without its window")]
    InvalidCeiling,
    #[msg("Leader equity for copy sizing must be positive")]
    NonPositiveEquity,
    #[msg("Leader equity for copy sizing was not computed in this slot")]
    StaleEquity,
    #[msg("Copy sizing needs a positive lot")]
    InvalidLot,
    #[msg("Copy sizing needs a positive price")]
    InvalidPrice,
    #[msg("The leader's position did not change")]
    NoPositionChange,
    #[msg("Side must be buy (0) or sell (1)")]
    InvalidSide,
    /// Raised by the slice open and the chunk for account counts that do not
    /// match their makers and follower groups; the message names the removed
    /// single-maker slice's shape and is kept so the code stays stable.
    #[msg("Copy slice account counts do not match the leader leg and the follower groups")]
    SliceAccounts,
    #[msg("Copy follower account is not the mandate's, the leader's or this pool's")]
    FollowerBinding,
    #[msg("An account appears twice in a copy slice")]
    DuplicateSliceAccount,
    #[msg("A copy follower cannot be the leader or the maker of its slice")]
    FollowerIsParty,
    /// Raised by `settle_strategy_fill` for a named strategy side.
    #[msg("The leader order digest does not match the leader's signed order")]
    LeaderDigest,
    #[msg("A copy slice needs at least one follower")]
    NoFollowers,
    #[msg("A copy slice has more followers than the protocol ceiling allows")]
    TooManyFollowers,
    /// Raised by `settle_strategy_fill` for an isolated-margin strategy order.
    #[msg("A copy slice settles cross-margin leader and maker orders only")]
    UnsupportedSlice,
    #[msg("The strategy-fill or leader record belongs to another root, leader, order or market")]
    RecordBinding,
    /// Raised by the chunk when its legs leave long and short unbalanced.
    #[msg("Long and short exposure do not offset after the copy slice")]
    ExposureMismatch,
    /// Raised by the chunk above its measured leg limit.
    #[msg("A copy slice plans more follower legs than its compute budget allows")]
    TooManyLegs,
    #[msg("The copy slice, strategy, strategy fill or market belongs to another leader, root or sequence")]
    SliceBinding,
    #[msg("The leader order has no uncopied fill")]
    NoUncopiedFill,
    #[msg("The slice's best bid and ask are missing, one-sided, locked, crossed or too wide")]
    BboInvalid,
    #[msg("The slice midpoint or a maker price is outside the band around the index")]
    SliceBand,
    #[msg(
        "A slice maker order has the wrong side, time in force, margin mode or order, or repeats"
    )]
    MakerOrder,
    #[msg("A slice may not trade against an order of its own leader")]
    MakerIsLeader,
    #[msg(
        "A slice maker reserve is zero, not a lot multiple, or above the order's remaining size"
    )]
    MakerReserve,
    #[msg("A copy slice or chunk has more makers than allowed")]
    TooManyMakers,
    #[msg("Slice demand does not match its crossing and maker reservations")]
    DemandMismatch,
    #[msg("The copy slice is sealed: no maker can be added")]
    SliceSealed,
    #[msg("The copy slice is not sealed yet")]
    SliceNotSealed,
    #[msg("A slice maker order was filled elsewhere since it was reserved")]
    SliceMakerMoved,
    #[msg("A chunk follower was already copied for this slice")]
    FollowerAlreadyCopied,
    #[msg("A chunk gives a quantity to a follower the slice allows none")]
    FollowerIneligible,
    #[msg("A chunk gives a follower more than its allowed share")]
    AboveFairShare,
    #[msg("A chunk leg has invalid sides, indices, sums or order")]
    LegInvalid,
    #[msg(
        "A chunk takes the slice beyond its committed crossing, capacity, reservations or demand"
    )]
    SliceOverCommitted,
    #[msg("The slice price residual would go below zero")]
    PriceResidual,
    #[msg("The copy slice is still open: it can be closed only after its deadline")]
    SliceStillOpen,
    #[msg("A named strategy side's digest, strategy or record does not match the fill")]
    StrategySide,
    /// Raised only by `settle_strategy_fill` under a copy policy that leaves a
    /// marketable leader fill uncopyable, behind an open run. The shipped
    /// policy (`CopiedAfterLeader`) copies every leader fill, so no shipped
    /// path raises it; the code is kept for that policy switch.
    #[msg("The leader order has an uncopied run that only a slice of its own may copy")]
    LeaderRunOrder,
    #[msg("The copy slice is past its deadline: no maker can be added")]
    SliceExpired,
    #[msg("A copy leg would trade between two accounts of the same wallet")]
    SelfTrade,
    #[msg("An earlier run of this leader in this market has not been opened by a slice")]
    RunOutOfOrder,
    #[msg("The leader's strategy already holds unopened runs in its maximum number of markets")]
    RunTableFull,
    #[msg("A later run of this leader in this market has started: open the earlier runs, then resend the fill")]
    RunSuperseded,
}

/// Leader strategy errors: publishing, the leader's lifecycle and the config
/// authority's hold. Append-only. A follower's mandate refused because of the
/// strategy fails with `CopyMandateError` instead.
#[error_code(offset = 9600)]
pub enum StrategyError {
    #[msg("Strategy account does not match the leader, the leader's trader account or the root")]
    Binding,
    #[msg("That strategy state change is not allowed")]
    InvalidTransition,
    #[msg("A protocol role key cannot lead a strategy")]
    RoleKey,
    #[msg("A strategy must allow copy, fade or both")]
    NoMode,
    #[msg("A follower trader account cannot lead a strategy; release it first")]
    FollowerCannotLead,
}

/// Wallet compliance: the Vega compliance read on every instruction a
/// wallet signs (9711-9712) and the deposit and withdrawal approval (9713 on).
/// 9700-9710 belonged to Vega's removed per-wallet list and its status copy on
/// each trader account; none of them is returned any more (fills, copies and
/// the other settler paths read no compliance state). They stay because codes
/// are append-only. Append-only.
#[error_code(offset = 9700)]
pub enum ComplianceError {
    /// No longer returned: the copy paths no longer read the leader's trader
    /// account for a status copy.
    #[msg("The wallet's compliance record is not at its address, not this program's, or for another wallet or root")]
    Binding,
    /// No longer returned: the compliance key is removed.
    #[msg("Signer is not the compliance key, or no compliance key is set")]
    Unauthorized,
    /// No longer returned: the status setter is removed.
    #[msg("The wallet already has that compliance status")]
    StatusUnchanged,
    /// No longer returned: the status setter is removed.
    #[msg("The trader accounts must be the wallet's address for every index below the cap, in order and writable, each the wallet's trader account or empty")]
    TraderAccountList,
    /// No longer returned: signed orders no longer read a status copy (the
    /// sequencer's eligibility check stops a restricted wallet's orders).
    #[msg("The wallet's compliance status does not allow this action")]
    WalletBlocked,
    /// No longer returned, as `WalletBlocked`.
    #[msg("The wallet may only close positions, with reduce-only orders")]
    ReduceOnlyRequired,
    /// No longer returned: deposits no longer read the status copy.
    #[msg("The wallet may deposit only what covers its pending loss and repays its credit line")]
    DepositAboveOwed,
    /// No longer returned: withdrawals read the Vega compliance program instead.
    #[msg("The wallet's compliance status does not allow withdrawals")]
    WithdrawalBlocked,
    /// No longer returned: copies no longer read the leader's status copy. A
    /// mandate on a restricted leader is refused with `WalletRestricted`.
    #[msg("The leader's wallet is blocked by compliance")]
    LeaderBlocked,
    /// No longer returned: a buyer's registry record is read instead.
    #[msg("The buyer's wallet is blocked by compliance")]
    BuyerBlocked,
    /// No longer returned: a voluntary lot's purchase reads the seller's
    /// registry record instead.
    #[msg("The seller's wallet is fully blocked, so its voluntary lot cannot be bought")]
    SellerBlocked,
    /// The registry record passed for a wallet is not at the address Vega
    /// derives for it, or a non-empty account there is not a valid record.
    #[msg("The restriction account is not the wallet's registry record address, or the record is malformed")]
    RestrictionBinding,
    /// The wallet has a record in the Vega compliance program.
    #[msg("The wallet is restricted in the Vega compliance program")]
    WalletRestricted,
    #[msg("The instruction right before this one must be the compliance approval's Ed25519 verification")]
    ApprovalMissing,
    #[msg("The compliance approval's Ed25519 instruction is not the single-signature inline layout")]
    ApprovalLayout,
    #[msg("The compliance approval is not signed by the compliance attester, or no attester is set")]
    ApprovalSigner,
    #[msg("The compliance approval is for another action, program, wallet, mint, amount or token account")]
    ApprovalMismatch,
    #[msg("The compliance approval has expired")]
    ApprovalExpired,
    #[msg("The compliance approval expires further ahead than the protocol allows")]
    ApprovalTooLong,
    #[msg("An instruction that needs a compliance approval must be called at the top level of the transaction")]
    ApprovalNotTopLevel,
}

/// A market's trading rules: its status, price grid, minimum, caps and
/// designated makers, kept in the market account's rules region.
#[error_code(offset = 9800)]
pub enum MarketRulesError {
    #[msg("The market is halted")]
    MarketHalted,
    #[msg("The market is reduce-only")]
    MarketReduceOnly,
    #[msg("The market's rules changed since the expected revision")]
    StaleMarketRevision,
    #[msg("The market has no valid trading rules")]
    InvalidMarketRules,
    #[msg("Unknown market status, or the signer may not set it")]
    InvalidMarketStatus,
    #[msg("The market already has that status")]
    MarketStatusUnchanged,
    #[msg("The market has the most designated makers it can hold")]
    TooManyDesignatedMakers,
    #[msg("The price is not on the market's tick grid")]
    OffTickPrice,
    #[msg("The size is not a multiple of the market's lot")]
    OffLotSize,
    #[msg("The order is below the market's minimum notional")]
    BelowMinimumNotional,
    #[msg("The account's position in this market would exceed its cap")]
    AccountMarketCapExceeded,
    #[msg("A maintenance-margin raise above the live step needs the market reduce-only or halted")]
    MaintenanceRaiseNeedsRestrictedMarket,
    #[msg("A tick or lot change needs the market halted")]
    GridChangeNeedsHaltedMarket,
    #[msg("The maintenance-raise step is above the maximum")]
    MaintenanceRaiseStepAboveMax,
    #[msg("The maintenance-raise step equals the current one")]
    MaintenanceRaiseStepUnchanged,
    #[msg("The maintenance margin would rise more than the live step within the raise window")]
    MaintenanceRaiseWindowExceeded,
    #[msg("The market has not held its restricted status for the minimum time")]
    MarketRestrictedTooShort,
    #[msg("The raise window or the restricted minimum is out of bounds")]
    MarketChangeTimingInvalid,
    #[msg("The raise window and the restricted minimum equal the current ones")]
    MarketChangeTimingUnchanged,
    #[msg("The protocol config is not the current version, or its live-change step, window or minimum is out of bounds")]
    MarketChangeConfigInvalid,
}

/// Liquidation, insurance and ADL. Each code is fixed by the liquidation
/// design's error table (9900-9963, then appended from 9964), so every
/// variant carries its explicit discriminant: a variant added later at its
/// reserved code never moves another one. 9945 (`LotListFull`) is declared
/// but never raised: an event holds one lot at a time. 9959 (a retired
/// snapshot check) is not declared and is never reused.
#[error_code(offset = 9900)]
pub enum LiquidationError {
    #[msg("A liquidation price is missing, stale, zero or otherwise unusable")]
    PriceInvalid = 6,
    #[msg("The fill would take the market side above its round quota")]
    QuotaExceeded = 9,
    #[msg("The fill price is outside the liquidation price bound")]
    PriceBound = 11,
    #[msg("The ADL candidate ranks before the last one taken")]
    AdlOrder = 14,
    #[msg("A liquidation policy or insurance value is out of bounds")]
    PolicyValueInvalid = 42,
    #[msg("The initial margin is below the maintenance margin")]
    MarginInputsInvalid = 46,
    #[msg("The liquidation amount is zero")]
    ZeroAmount = 48,
    #[msg("The fill takes the event above its fair share of the round")]
    FairShareExceeded = 49,
    #[msg("The liquidation mark and safety prices differ by more than the policy allows")]
    SafetyDivergence = 7,
    #[msg("The insurance withdrawal is above the balance less the open event budgets")]
    InsuranceSurplusLocked = 19,
    #[msg("A liquidation round account is not the canonical one for the pool and market")]
    RoundAccountMismatch = 27,
    #[msg("The signer is not the liquidation key, or no liquidation key has accepted")]
    NotLiquidationKey = 30,
    #[msg("The insurance fund is not ready: disabled, a share is 0, or below its minimum balance")]
    InsuranceNotReady = 31,
    #[msg("Insurance cannot be disabled, nor a share set to 0, while liquidation is enabled")]
    InsuranceRequired = 32,
    #[msg("The market has no row in the liquidation policy")]
    MarketNotInPolicy = 39,
    #[msg("The policy update names a revision other than the current one")]
    PolicyRevisionStale = 43,
    #[msg("The signer may not make this liquidation policy or insurance change")]
    WrongAuthority = 44,
    #[msg("Health snapshot parts are out of order, of another sequence, or too far apart")]
    SnapshotPartOrder = 54,
    #[msg("The health snapshot does not match the trader's positions, collateral or accounts")]
    SnapshotMismatch = 55,
    #[msg("Only the writer or the liquidation key may restart or close this young snapshot")]
    SnapshotLocked = 58,
    #[msg("A risk setting or a funding publication changed since the health snapshot")]
    SnapshotSettingsChanged = 60,
    #[msg("The account is held for liquidation; this action is refused until the hold ends")]
    LiquidationHold = 61,
    #[msg("A market with open interest cannot leave the liquidation policy")]
    MarketOpenInterest = 64,
    #[msg("Every policy market must be verified, at the current risk settings, before enabling")]
    MarketsNotVerified = 65,
    /// Retired with the old liquidation, ADL and default routes; the code
    /// stays reserved and is not exported to the IDL.
    #[msg(
        "The old liquidation, ADL and default routes are closed once the liquidation policy exists"
    )]
    LegacyLiquidationClosed = 66,
    #[msg("While liquidation is enabled every tradable market needs a liquidation policy row")]
    MarketNotCovered = 67,
    #[msg("While liquidation is enabled an Active market keeps its policy row")]
    MarketActive = 68,
    #[msg("The liquidation policy is not enabled")]
    PolicyDisabled = 0,
    #[msg("This liquidation stage is paused")]
    StagePaused = 1,
    #[msg("The account is not below its maintenance margin")]
    VictimHealthy = 2,
    #[msg("The trader account already has an open liquidation event")]
    EventOpen = 3,
    #[msg("Liquidation is closed: inside the weekly window or its reopen delay")]
    SessionClosed = 5,
    #[msg("The market's current liquidation round has not ended")]
    RoundNotReady = 8,
    #[msg("The loan is healthy: the debt is below its liquidation value")]
    LoanHealthy = 22,
    #[msg("Loan-health liquidation is not enabled")]
    LoanHealthDisabled = 23,
    #[msg("A counted collateral entry has no liquidation threshold: set every threshold first")]
    ThresholdUnset = 24,
    #[msg("The account is locked in a liquidation event; this action is refused")]
    EventLocked = 25,
    #[msg("No open liquidation event counts demand in this market")]
    NoLiquidationDemand = 28,
    #[msg("A liquidation round account of a held market is missing or out of order")]
    DemandAccountsIncomplete = 37,
    #[msg("The liquidation event does not match the accounts passed, or is closed")]
    EventMismatch = 47,
    #[msg("A reducing fill of a locked account needs its event and the market's round account")]
    DemandStale = 50,
    #[msg("The health snapshot is missing a part")]
    SnapshotIncomplete = 51,
    #[msg("The health snapshot is too old, crossed a UTC hour, or the account changed since")]
    SnapshotExpired = 52,
    #[msg("A price moved more than the snapshot band since the health snapshot")]
    SnapshotPriceMoved = 53,
    #[msg("Fair shares were already allocated this round, or no round is open")]
    FairShareOrder = 57,
    #[msg("Part 2 of the health snapshot is older than begin allows")]
    SnapshotPart2TooOld = 63,
    #[msg("Liquidation cannot begin while collateral recognition is on: the larger-line draw is not available")]
    LineDrawUnavailable = 69,
    #[msg("The event's health is below its target and no other end condition holds")]
    TargetNotReached = 18,
    #[msg("Every open lot of the event must be passed and cancelled first")]
    LotsStillOpen = 33,
    #[msg("This liquidation step is not allowed in the event's current stage")]
    WrongStage = 4,
    #[msg("The stage transition is not allowed, or its condition does not hold")]
    StageConditions = 17,
    #[msg("Liquidation cannot be enabled until every liquidation stage is built")]
    LiquidationStagesIncomplete = 70,
    #[msg("A cover drew more than the event snapshot's reservation")]
    SnapshotReservationMismatch = 71,
    #[msg("Opening or increasing an isolated position is refused until liquidation covers isolated positions")]
    IsolatedOpensDisabled = 72,
    #[msg("The leftover-cash loan repayment is zero: no debt, no repayable cash, or no headroom")]
    NothingToRepay = 35,
    #[msg("Repaying the loan from leftover cash is off for margin events")]
    RepayDisabled = 36,
    #[msg("A leftover-cash loan repayment is due before the event can finish")]
    RepayDue = 73,
    #[msg("The fill's market is not the event's highest-ranked market with quota left")]
    CloseOrder = 10,
    #[msg("The maker's owner wallet is the liquidated trader's owner wallet")]
    SelfTrade = 12,
    #[msg("The account's health is already at or above the liquidation target")]
    TargetReached = 20,
    #[msg("No liquidation round of the market is open: it ended or never started")]
    RoundExpired = 26,
    #[msg("The quantity is above what the event still has to close in the market")]
    ExceedsRemaining = 29,
    #[msg(
        "The maker cannot be read whole within the account limit and has no usable health snapshot"
    )]
    MakerSnapshotRequired = 56,
    #[msg("A lot account is not an open lot of this event, belongs to another event or trader, or is passed twice")]
    LotAccountMismatch = 34,
    #[msg("The lot's proceeds are locked for a repayment and must be applied before it can be cancelled")]
    ProceedsLocked = 40,
    #[msg("The event's sale target is already met: nothing is left to sell for")]
    SaleTargetMet = 41,
    /// Reserved, never raised: an event holds one lot at a time, so its lot
    /// list cannot fill. Kept at its code so no code is ever reused.
    #[msg("The event already lists the most open lots it can track")]
    LotListFull = 45,
    #[msg("The line owes nothing more that a lender loss could record")]
    NothingToWriteOff = 74,
    #[msg(
        "A deficit sale needs the auction market's maximum discount below the collateral's haircut"
    )]
    DiscountNotBelowHaircut = 75,
    #[msg("The maker's whole read and the close-order proofs exceed the transaction account limit: use another maker")]
    FillOverAccountLimit = 76,
    #[msg("No sale proceeds of this mint are locked for a repayment")]
    NoLockedProceeds = 77,
    #[msg("The collateral can still be sold: its auction market is enabled and its price usable")]
    CollateralSellable = 78,
    #[msg("The liquidation lot has not reached the end of its life")]
    LotNotExpired = 79,
    #[msg("Collateral auctions are paused or off: no buyer can take a lot, so the key can neither cancel a liquidation lot nor mark its collateral unsellable")]
    AuctionsClosed = 80,
    #[msg("A forced lot opens for a pending loss only after the event's cover has tried the credit line")]
    EventCoverRequired = 81,
    #[msg("The mint can be sold now (its auction market enabled and its price fresh): it is not recovered, a lot sells it")]
    MintSellableAgain = 82,
    #[msg("What the event still owes is already covered by the collateral recovered for it, at its haircut value")]
    NothingToRecover = 83,
    #[msg("The insurance fund has nothing to pay for this event: no pending loss, the event's budget spent or the fund empty")]
    NothingToInsure = 84,
    /// Declared at its design number with the insurance step that raises it.
    #[msg("The insurance fund is disabled")]
    InsuranceDisabled = 16,
    #[msg(
        "Under the soft pause a hand-off event finishes only once its uncovered-loss lot is open"
    )]
    HandOffSalePending = 85,
    #[msg("The insurance fund's vault is frozen: nothing can be paid from it")]
    InsuranceVaultFrozen = 86,
    #[msg("A loss the collateral recovered for the event backs keeps the account locked until it is paid or claimed")]
    RecoveredLossPending = 87,
    /// Declared at its design number with position ADL, which raises it.
    #[msg("Position ADL is not due: the market side's failed rounds, their time or the event's share of them are short")]
    AdlNotDue = 13,
    /// Declared at its design number with position and loss ADL.
    #[msg("The ADL counterparty or winner is not eligible: same wallet, wrong side, blocked, held or locked, isolated, no profit, no equity, or the amount is above its profit, its position or the loss")]
    AdlIneligible = 15,
    #[msg("The liquidation order has expired: the fill landed at or after its expires_at")]
    LiquidationOrderExpired = 88,
    #[msg(
        "The liquidation order names another event: its event_seq is not the trader's open event"
    )]
    LiquidationOrderWrongEvent = 89,
    #[msg("The liquidation order names another round: its round_seq or round_started_ts is not the market round's current one")]
    LiquidationOrderWrongRound = 90,
    #[msg("The liquidation order names another market or side: its market_index is not the traded market's, or its side is not the event's side there")]
    LiquidationOrderWrongMarket = 91,
    #[msg("The fill price is worse than the liquidation order's worst price")]
    LiquidationOrderPriceBound = 92,
    #[msg("The fill would take the liquidation order past its max_quantity")]
    LiquidationOrderOverfill = 93,
    #[msg("The stated order_prior_filled is not the liquidation order's filled size on chain (0 for a new order_id)")]
    LiquidationOrderReplay = 94,
    #[msg("The liquidation order is superseded: its order_id is 0 or below the newest order_id the event has seen for the market")]
    LiquidationOrderSuperseded = 95,
    /// Declared at its design number with the escape that raises it.
    #[msg("The escape is not due: it is disabled (escape_after_secs 0), the event made progress within the delay, the market's price is usable, or the market is already released")]
    EscapeNotDue = 38,
    #[msg("The position ADL counterparty is held before a liquidation or locked in its own liquidation event")]
    AdlCounterpartyInLiquidation = 96,
}

/// Codes of the liquidation follow-ups that came after the 9900 range was
/// nearly used up (9997-9999 left): the junior liquidation fee owed after an event.
#[error_code(offset = 8400)]
pub enum LiquidationRecoveryError {
    #[msg("A liquidation fee is still owed: deposit, or collect it from free cash, before withdrawing")]
    LiquidationFeeOwed,
    #[msg("Nothing to collect: no liquidation fee is owed, or the trader has no free cash")]
    NothingToCollect,
    #[msg(
        "Anyone may collect the liquidation fee owed only from an account with no open position"
    )]
    FeeCollectPositionsOpen,
    #[msg("The recovered collateral's mint cannot be sold now: its auction market is off or its price unusable")]
    MintStillUnsellable,
    #[msg("No collateral recovered for the event still backs it: nothing to release")]
    NoBackedLoss,
    #[msg("Recovered collateral keeps backing the loss until the event has made no progress for the escape delay")]
    BackingHoldActive,
    #[msg("Recovered collateral still backs this event: restore it or release its backing first")]
    RecoveredUnitsBacking,
    #[msg("Enabling liquidation needs a settler key: the escape and the copy exits of a locked follower depend on it")]
    SettlerKeyRequired,
    #[msg("Enabling liquidation needs an escape delay above 0, and an enabled policy cannot set it to 0")]
    EscapeDelayRequired,
    #[msg("A liquidation fee is collected only after every loss: an isolated compartment still has negative cash")]
    IsolatedLossFirst,
    #[msg("While the account is locked in a liquidation event, only more of a collateral mint it already holds may be deposited")]
    NewCollateralMintLocked,
    #[msg("The event's recovered collateral backing was already released: nothing more is recovered for it")]
    RecoveryReleased,
    #[msg("The event's held claim is missing, extra, or not its canonical, writable account")]
    HeldClaimMismatch,
    #[msg("Insurance or loss ADL has paid on this event: its recovered collateral stays held for them and is released, not restored")]
    ClaimedUnitsHeld,
    #[msg("The trader still holds collateral that owes the insurance fund or the lenders for this event: sell it by a liquidation lot, or recover and release it, before the event ends")]
    RestoredClaimsDue,
    #[msg("The held claim's event is still the trader's open event: a held sale or return waits until it closes")]
    HeldEventOpen,
    #[msg("The recovered collateral's backing was not released: its units are not held for the insurance fund")]
    UnitsNotHeld,
    #[msg("A held sale of this record is already open")]
    HeldSaleOpen,
    #[msg("No held sale of this record is open")]
    HeldSaleNotOpen,
    #[msg("Nothing is owed out of the held units any more: return them to the trader instead")]
    HeldClaimSettled,
    #[msg("Something is still owed out of the held units: sell them before returning the rest")]
    HeldClaimOwed,
    #[msg("A held sale sells no more than the record holds and than what the claim still needs at this price")]
    HeldSaleQuantity,
    #[msg("A record of the held claim still holds units, or a record passed is not one of its emptied records")]
    HeldRecordsLeft,
    #[msg("A market the escape released still holds a position of the trader: insurance, loss ADL and the lenders' write-off wait until the trader's own fill closes it and the event snapshot is refreshed, or the escape ends the event")]
    ReleasedPositionOpen,
}

/// Retired: raised only by the removed default-insurance routes. Kept
/// declared so codes 8200-8299 are never reused; not exported to the IDL.
#[error_code(offset = 8200)]
pub enum DefaultInsuranceError {
    #[msg("Selected compartment is not insolvent")]
    NotDefault,
    #[msg("No attributed insurance whole atom available")]
    NoInsurance,
    #[msg("Saved loss snapshot changed; reconciliation required")]
    SnapshotDrift,
    #[msg("Permanent default progress mismatch")]
    Progress,
}

/// Retired: raised only by the removed book-liquidation routes. Kept
/// declared so codes 8500-8599 are never reused; not exported to the IDL.
#[error_code(offset = 8500)]
pub enum BookLiquidationError {
    #[msg("Book liquidation is disabled")]
    BookLiquidationDisabled,
    #[msg("Selected victim compartment is healthy")]
    VictimHealthy,
    #[msg("Liquidation stop threshold reached")]
    StopReached,
    #[msg("Maker owner is not designated for this market")]
    NotDesignatedMaker,
    #[msg("Invalid signed book liquidation maker order")]
    InvalidBookOrder,
    #[msg("Execution is outside the liquidation band")]
    OutsideLiquidationBand,
    #[msg("Owner-funded execution crosses bankruptcy")]
    BeyondBankruptcy,
    #[msg("Liquidation round quota exceeded")]
    RoundLimit,
    #[msg("Liquidation round cooldown has not elapsed")]
    RoundTooEarly,
    #[msg("Book liquidation event progress mismatch")]
    EventProgress,
    #[msg("Book liquidation insurance event cap exceeded")]
    InsuranceEventCap,
    #[msg("Liquidation fee lacks funded backing")]
    UnfundedFee,
    #[msg("Book liquidation has unresolved debt or escrow")]
    UnresolvedDebt,
    #[msg("Book liquidation account budget is unsupported")]
    UnsupportedAccountBudget,
    #[msg("Book liquidation action is not implemented in this slice")]
    ActionUnsupported,
}

/// Retired: raised only by the removed second insurance-account routes. Kept
/// declared so codes 8600-8649 are never reused; not exported to the IDL.
#[error_code(offset = 8600)]
pub enum RetiredInsuranceError {
    #[msg("Only the canonical original insurance account can migrate")]
    NotMigratable,
    #[msg("Invalid insurance account encoding")]
    Encoding,
    #[msg("Insurance cap revision does not match")]
    CapRevision,
    #[msg("Insurance event share exceeds 10000 basis points")]
    ShareBounds,
    #[msg("Invalid insurance attribution or unavailable attributed funds")]
    Attribution,
}

/// Retired: raised only by the removed book-liquidation waterfall. Kept
/// declared so codes 8650-8699 are never reused; not exported to the IDL
/// (a fresh deployment has no transaction history that could carry them).
#[error_code(offset = 8650)]
pub enum BookWaterfallError {
    #[msg("Book liquidation arithmetic overflow or unrepresentable amount")]
    Math,
    #[msg("Book liquidation insurance event cap exceeded")]
    InsuranceEventCap,
    #[msg("Book liquidation price exceeds the owner's bankruptcy bound")]
    BeyondBankruptcy,
    #[msg("Book liquidation price is outside the MARK band")]
    OutsideBand,
    #[msg("Invalid book liquidation tier configuration")]
    InvalidTier,
    #[msg("Liquidation fee would consume the root collector reserve")]
    UnfundedFee,
    #[msg("Book liquidation custody or ledger invariant failed")]
    LedgerInvariant,
    #[msg("Book liquidation MARK must be positive")]
    InvalidMark,
    #[msg("Book liquidation current leg must be nonzero")]
    InvalidQuantity,
    #[msg("Book liquidation event share exceeds 10000 bps")]
    InvalidShare,
    #[msg("Book liquidation fee settlement must be positive")]
    InvalidAmount,
    #[msg("Insufficient actual insurance custody")]
    InsufficientCustody,
}

/// Retired: raised only by the deleted in-Vega debt routes. Kept registered so
/// codes 8300-8399 are never reused.
#[error_code(offset = 8300)]
pub enum LegacyDebtError {
    #[msg("Legacy debt instructions require an existing historical receipt; use the snapshot-backed instruction for new debt")]
    HistoricalReceiptRequired,
}

/// Retired: raised only by the deleted domain-3 withdrawal routes. Kept
/// registered so codes 8800-8899 are never reused.
#[error_code(offset = 8800)]
pub enum RetiredWithdrawalError {
    /// 8800: an authentic preparation no longer matches live state, time or nonce.
    #[msg("Withdrawal preparation is stale; prepare again")]
    PreparationStale,
    /// 8801: the withdrawal graph exceeds the supported split capacity.
    #[msg("Withdrawal account shape exceeds the supported split capacity")]
    ShapeOverCap,
    /// 8802: an absent deficit sidecar is never interpreted as zero.
    #[msg("Pool deficit is not initialized")]
    DeficitUnavailable,
    /// 8803: no late migration from a zero NET aggregate is permitted.
    #[msg("Deficit bootstrap requires a fresh pool identity")]
    DeficitBootstrapNotFresh,
}

/// Retired: raised only by the deleted in-Vega debt interest code. Kept
/// declared so codes 8900-8999 are never reused; not exported to the IDL.
#[error_code(offset = 8900)]
pub enum DebtInterestError {
    #[msg("Debt interest terms, original consent and servicing are not approved; nonzero interest is disabled")]
    InterestTermsPending,
}

/// The sUSDaf settlement rate (`SettlementRate`, its reading and the
/// conversions at it). An account of the staking program refused, or a
/// guard setting out of bounds, keeps `CollateralError::RateSourceInvalid`
/// (9220) or `RateGuardInvalid` (9221). Append-only.
#[error_code(offset = 8000)]
pub enum SettlementRateError {
    /// 8000: the reading is Broken (no sUSDaf supply, no vault balance, a
    /// rate of 0 or above `u64`) or the rate account is not initialised.
    #[msg("The sUSDaf settlement rate is unavailable: no supply, no vault balance, out of range, or not initialised")]
    SettlementRateUnavailable,
    /// 8001: a path that needs a Valid reading ran while the reading is
    /// below the guard's drop floor.
    #[msg("The sUSDaf settlement rate is below the guard's drop floor (alarm)")]
    SettlementRateAlarm,
    /// 8002: a conversion overflowed, or ran at a rate of 0.
    #[msg("A conversion between USD and sUSDaf shares overflowed")]
    ShareConversion,
    /// 8003: a cash bucket read for a conversion holds negative shares or a
    /// positive USD part, shapes no write produces (a corrupted account).
    #[msg("A cash balance holds negative shares or a positive USD part")]
    UnsplitBalance,
    /// 8004: `record_settlement_rate_state` found the reading in the class
    /// the rate account already records: nothing to write.
    #[msg("The settlement rate's recorded state already matches the reading")]
    RateStateUnchanged,
}

#[cfg(test)]
mod tests;
