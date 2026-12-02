use anchor_lang::prelude::*;

/// vega-liquidity errors, codes 10000-10999. The range sits above every Vega
/// error range (6000-6101 and offsets 7000-9500, each at most 100 codes) and
/// below the 11000 offset planned for vega-oracle, so a code seen in a Vega
/// transaction that failed inside this program cannot be read as a Vega error.
///
/// Append-only: never reorder, rename or reuse a variant. `errors/tests.rs`
/// pins every code.
#[error_code(offset = 10000)]
pub enum LiquidityError {
    #[msg("Signer does not hold the required role")]
    Unauthorized, // 10000
    #[msg("Signer is not the program upgrade authority")]
    NotUpgradeAuthority, // 10001
    #[msg("Role key is the default key or duplicates another role")]
    InvalidAuthority, // 10002
    #[msg("No pending key for this role")]
    NoPendingRole, // 10003
    #[msg("Caller is not Vega's liquidity caller PDA")]
    InvalidCaller, // 10004
    #[msg("CPI interface version mismatch")]
    InterfaceVersionMismatch, // 10005
    #[msg("Paused")]
    Paused, // 10006
    #[msg("Debt-pool borrowing is disabled")]
    BorrowDisabled, // 10007
    // Retired with the earlier sale model; kept so the code is not reused.
    #[msg("Collateral sales are disabled")]
    SalesDisabled, // 10008
    #[msg("Liquidation use is on hold")]
    OnHold, // 10009
    #[msg("Amount must be greater than zero")]
    ZeroAmount, // 10010
    #[msg("Amount is below the minimum borrow")]
    BelowMinBorrow, // 10011
    #[msg("Debt pool has insufficient free cash")]
    InsufficientPoolCash, // 10012
    #[msg("Debt limit per record exceeded")]
    DebtLimitExceeded, // 10013
    #[msg("Nothing to repay")]
    NothingToRepay, // 10014
    #[msg("Borrow record does not match the pool or trader account")]
    RecordMismatch, // 10015
    #[msg("Trader account is not a Vega trader account")]
    InvalidTraderAccount, // 10016
    #[msg("Invalid rate or debt parameters")]
    InvalidRateParams, // 10017
    // Retired with the earlier sale model; kept so the code is not reused.
    #[msg("Buyer is inactive or paused")]
    BuyerInactive, // 10018
    // Retired with the earlier sale model; kept so the code is not reused.
    #[msg("Collateral is not bought by this buyer or market")]
    CollateralNotBought, // 10019
    // Retired with the earlier sale model; kept so the code is not reused.
    #[msg("Buyer vault has insufficient USDaf")]
    BuyerUnderfunded, // 10020
    // Retired with the earlier sale model; kept so the code is not reused.
    #[msg("Sale exceeds the per-sale limit")]
    SaleLimitExceeded, // 10021
    // Retired with the earlier sale model; kept so the code is not reused.
    #[msg("Sale proceeds below the minimum")]
    SlippageExceeded, // 10022
    // Retired with the earlier sale model; kept so the code is not reused.
    #[msg("Keeper price is outside the oracle band")]
    KeeperPriceOutOfBand, // 10023
    // Retired: this program reads no oracle; kept so the code is not reused.
    #[msg("Invalid oracle account")]
    InvalidOracle, // 10024
    // Retired: this program reads no oracle; kept so the code is not reused.
    #[msg("Oracle price is stale")]
    OracleStale, // 10025
    // Retired: this program reads no oracle; kept so the code is not reused.
    #[msg("Oracle confidence too wide")]
    OracleConfidence, // 10026
    #[msg("Invalid mint")]
    InvalidMint, // 10027
    #[msg("Invalid token program")]
    InvalidTokenProgram, // 10028
    #[msg("Invalid token account")]
    InvalidTokenAccount, // 10029
    #[msg("Mint has an unsupported Token-2022 extension")]
    UnsupportedMintExtension, // 10030
    #[msg("Invalid Vega vault")]
    InvalidVegaVault, // 10031
    #[msg("Delegate missing or delegated amount too small")]
    DelegateMissing, // 10032
    #[msg("Received amount differs from the amount sent")]
    TransferAmountMismatch, // 10033
    #[msg("Same account passed for two roles")]
    DuplicateAccount, // 10034
    // Retired with the earlier sale model; kept so the code is not reused.
    #[msg("Premium above the maximum")]
    PremiumTooHigh, // 10035
    #[msg("Math overflow")]
    MathOverflow, // 10036
    // Retired with the earlier sale model; kept so the code is not reused.
    #[msg("Invalid price")]
    InvalidPrice, // 10037
    #[msg("Debt pool account is neither the program's pool nor empty")]
    InvalidDebtPool, // 10038
    // Refused by `set_auction_market` for the USDaf mint.
    #[msg("USDaf cannot be registered as sellable collateral")]
    UsdafNotSellable, // 10039
    // Retired with the earlier sale model; kept so the code is not reused.
    #[msg("Invalid sale-market parameters")]
    InvalidSaleParams, // 10040
    #[msg("Pool vault holds less than the pool's tracked cash")]
    PoolVaultShort, // 10041
    #[msg("Automatic repayment from settlement gains is disabled")]
    AutoRepayDisabled, // 10042
    #[msg("Destination is a Vega custody account or the pool's own vault")]
    InvalidDestination, // 10043
    #[msg("Debt accounting invariant violated")]
    AccountingInvariant, // 10044
    #[msg("Reservation would exceed the authorized limit")]
    AuthorizationExceeded, // 10045
    #[msg("Authorized limit is below the line already used")]
    AuthorizationBelowUsed, // 10046
    #[msg("Debt pool has too little unreserved cash for this reservation")]
    PoolCapacityExceeded, // 10047
    #[msg("Amount exceeds the record's reservation")]
    ReservationExceeded, // 10048
    #[msg("Credit-line reservation is disabled")]
    ReserveDisabled, // 10049
    #[msg("Consent sequence does not match the line record")]
    StaleConsent, // 10050
    #[msg("Amount exceeds the pool's unreserved cash")]
    InsufficientFreeCash, // 10051
    #[msg("Invalid credit-line parameters")]
    InvalidLineParams, // 10052
    #[msg("Credit-line record does not exist")]
    LineRecordMissing, // 10053
    #[msg("Collateral auctions are disabled")]
    AuctionDisabled, // 10054
    #[msg("Collateral auctions are paused")]
    AuctionPaused, // 10055
    #[msg("Auction market of this collateral is disabled")]
    AuctionMarketDisabled, // 10056
    #[msg("Invalid auction parameters")]
    InvalidAuctionParams, // 10057
    #[msg("Lot does not match the trader account, mint or lot id")]
    LotMismatch, // 10058
    #[msg("Lot has expired")]
    LotExpired, // 10059
    #[msg("Price differs from the lot's current price")]
    PriceMismatch, // 10060
    #[msg("Quantity exceeds what the lot has left")]
    LotQuantityExceeded, // 10061
    // Retired with the auction minimum fill; kept so the code is not reused.
    #[msg("Fill proceeds are below the market minimum")]
    BelowMinimumFill, // 10062
    #[msg("Price is below the lot's limit price")]
    BelowLimitPrice, // 10063
    // Retired with the auction allow-list; kept so the code is not reused.
    #[msg("Buyer is not on the auction allow-list")]
    BuyerNotAllowed, // 10064
    #[msg("Keeper reward is not approved; it must be zero")]
    KeeperRewardNotApproved, // 10065
    #[msg("Sale proceeds are locked for a pending repayment")]
    ProceedsLocked, // 10066
    #[msg("Lot cannot be converted")]
    LotNotConvertible, // 10067
    #[msg("Auction maximum discount must stay below the collateral haircut")]
    DiscountNotBelowHaircut, // 10068
    #[msg("Account is not Vega's collateral registry entry of the mint")]
    InvalidCollateralEntry, // 10069
    #[msg("Amount exceeds the loss written off for the line")]
    LenderLossNotRecorded, // 10070
    #[msg("Health resizes are switched off")]
    ResizeDisabled, // 10071
    #[msg("A revolving line must re-reserve released capacity")]
    ReReserveRequired, // 10072
}

#[cfg(test)]
mod tests;
