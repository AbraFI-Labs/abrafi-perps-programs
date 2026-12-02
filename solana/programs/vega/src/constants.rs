//! Every PDA seed prefix this program derives, in one place. Each account
//! type has its own prefix; `tests.rs` checks that no two prefixes are
//! equal and that every prefix pair where one starts the other cannot give
//! the same address (their full seed lists have different lengths).


/// `VegaState`, the root: `[VEGA_STATE_SEED]`.
pub const VEGA_STATE_SEED: &[u8] = b"vega";
/// `ProtocolConfig`: `[PROTOCOL_CONFIG_SEED, vega_state]`.
pub const PROTOCOL_CONFIG_SEED: &[u8] = b"protocol_config";
/// The program's token authority: `[VAULT_AUTHORITY_SEED]`.
pub const VAULT_AUTHORITY_SEED: &[u8] = b"vault_authority";
/// `VaultLedger` of a mint: `[VAULT_LEDGER_SEED, mint]`.
pub const VAULT_LEDGER_SEED: &[u8] = b"vault";
/// `TraderAccount`: `[TRADER_SEED, owner, account_index (u16 LE)]`.
pub const TRADER_SEED: &[u8] = b"trader";
/// `AgentAuth`: `[AGENT_AUTH_SEED, trader, agent]`.
pub const AGENT_AUTH_SEED: &[u8] = b"agent";
/// `AgentNonce`, the agent's cancel watermark: `[AGENT_NONCE_SEED, trader, agent]`.
pub const AGENT_NONCE_SEED: &[u8] = b"agent_nonce";
/// `PerpMarket`: `[PERP_MARKET_SEED, market_index (u16 LE)]`.
pub const PERP_MARKET_SEED: &[u8] = b"perp_market";
/// `MarketNameReservation`: `[MARKET_NAME_SEED, vega_state, sha256(symbol)]`.
pub const MARKET_NAME_SEED: &[u8] = b"market_name";
/// `CollateralAsset`: `[COLLATERAL_ASSET_SEED, vega_state, mint]`.
pub const COLLATERAL_ASSET_SEED: &[u8] = b"collateral_asset";
/// A collateral entry's token vault: `[COLLATERAL_VAULT_SEED, collateral_asset]`.
pub const COLLATERAL_VAULT_SEED: &[u8] = b"collateral_vault";
/// `FundingCollateral`: `[FUNDING_COLLATERAL_SEED, pool, trader_account]`.
pub const FUNDING_COLLATERAL_SEED: &[u8] = b"funding_collateral";
/// `BorrowConsent`: `[BORROW_CONSENT_SEED, vega_state, trader_account]`.
pub const BORROW_CONSENT_SEED: &[u8] = b"borrow_consent";
/// `CashPool`: `[CASH_POOL_SEED, vega_state, quote_mint, epoch (u64 LE)]`.
pub const CASH_POOL_SEED: &[u8] = b"cash_pool";
/// `FundingMarket`: `[FUNDING_MARKET_SEED, pool, perp_market]`.
pub const FUNDING_MARKET_SEED: &[u8] = b"funding_market";
/// `FundingBook`: `[FUNDING_BOOK_SEED, pool, perp_market]`.
pub const FUNDING_BOOK_SEED: &[u8] = b"funding_book";
/// `FundingCash`: `[FUNDING_CASH_SEED, pool, trader_account]`.
pub const FUNDING_CASH_SEED: &[u8] = b"funding_cash";
/// `FundingPortfolio`: `[FUNDING_PORTFOLIO_SEED, pool, trader_account]`.
pub const FUNDING_PORTFOLIO_SEED: &[u8] = b"funding_portfolio";
/// `FundingCompartmentCarry`: `[FUNDING_COMPARTMENT_SEED, portfolio]`.
pub const FUNDING_COMPARTMENT_SEED: &[u8] = b"funding_compartment";
/// A cash pool's token vault: `[CASH_VAULT_SEED, pool]`.
pub const CASH_VAULT_SEED: &[u8] = b"cash_vault";
/// `FundingSettlement`: `[FUNDING_SETTLEMENT_SEED, pool, trader_account]`.
pub const FUNDING_SETTLEMENT_SEED: &[u8] = b"funding_settlement";
/// `FundingSettlementLedger`: `[FUNDING_SETTLEMENT_LEDGER_SEED, pool]`.
pub const FUNDING_SETTLEMENT_LEDGER_SEED: &[u8] = b"funding_settlement_ledger";
/// `CopyConfig`: `[COPY_CONFIG_SEED, vega_state]`.
pub const COPY_CONFIG_SEED: &[u8] = b"copy_config";
/// A follower's copy mandate: `[COPY_MANDATE_SEED, owner, owner_index (u16 LE), leader, leader_index (u16 LE)]` (the type is named only in `copy_mandate.rs`).
pub const COPY_MANDATE_SEED: &[u8] = b"copy_mandate";
/// `CopyLeader`: `[COPY_LEADER_SEED, leader_trader_account]`.
pub const COPY_LEADER_SEED: &[u8] = b"copy_leader";
/// `Strategy`: `[STRATEGY_SEED, leader_trader_account]`.
pub const STRATEGY_SEED: &[u8] = b"strategy";
/// `StrategyFill`: `[STRATEGY_FILL_SEED, leader_trader_account, leader_order_digest]`.
pub const STRATEGY_FILL_SEED: &[u8] = b"strategy_fill";
/// `CopySlice`: `[COPY_SLICE_SEED, leader_trader_account, sequence (u64 LE)]`.
pub const COPY_SLICE_SEED: &[u8] = b"copy_slice";
/// `CopyPosition`: `[COPY_POSITION_SEED, mandate, market_index (u16 LE)]`.
pub const COPY_POSITION_SEED: &[u8] = b"copy_position";
/// `LiquidationPolicy`: `[LIQUIDATION_POLICY_SEED, vega_state, pool]`.
pub const LIQUIDATION_POLICY_SEED: &[u8] = b"liquidation_policy";
/// `LiquidationMarketRound`: `[LIQUIDATION_ROUND_SEED, pool, perp_market]`.
pub const LIQUIDATION_ROUND_SEED: &[u8] = b"liquidation_round";
/// `LiquidationEvent`: `[LIQUIDATION_EVENT_SEED, trader_account]`.
pub const LIQUIDATION_EVENT_SEED: &[u8] = b"liquidation_event";
/// `HealthSnapshot`: `[HEALTH_SNAPSHOT_SEED, trader_account]`.
pub const HEALTH_SNAPSHOT_SEED: &[u8] = b"health_snapshot";
/// `CollateralRecovery`, one per mint: `[COLLATERAL_RECOVERY_SEED, vega_state, mint]`.
pub const COLLATERAL_RECOVERY_SEED: &[u8] = b"recovery_ledger";
/// A recovery ledger's token vault, owned by the ledger itself:
/// `[COLLATERAL_RECOVERY_VAULT_SEED, collateral_recovery]`.
pub const COLLATERAL_RECOVERY_VAULT_SEED: &[u8] = b"recovery_vault";
/// `RecoveredCollateral`, what one event moved of one mint:
/// `[RECOVERED_COLLATERAL_SEED, pool, trader_account, event_seq (u64 LE), mint]`
/// (`event_seq` counts per pool, so the pool is part of the address).
pub const RECOVERED_COLLATERAL_SEED: &[u8] = b"recovered_collateral";
/// `HeldClaim`, the claims on one event's held units once their backing was
/// released: `[HELD_CLAIM_SEED, pool, trader_account, event_seq (u64 LE)]`
/// (`event_seq` counts per pool, so the pool is part of the address).
pub const HELD_CLAIM_SEED: &[u8] = b"held_claim";
/// `InsuranceFund`: `[INSURANCE_FUND_SEED, pool]`.
pub const INSURANCE_FUND_SEED: &[u8] = b"insurance_fund";
/// The insurance fund's token vault: `[INSURANCE_FUND_VAULT_SEED, pool]`.
pub const INSURANCE_FUND_VAULT_SEED: &[u8] = b"insurance_vault";
/// The insurance vault's token authority, data-less: `[INSURANCE_FUND_AUTHORITY_SEED, pool]`.
pub const INSURANCE_FUND_AUTHORITY_SEED: &[u8] = b"insurance_auth";
/// Published `ClearingPool` type, `[CLEARING_POOL_SEED, vega_state, quote_mint]`; no instruction creates it.
pub const CLEARING_POOL_SEED: &[u8] = b"clearing_pool";
/// Published `ClearingCash` type, `[CLEARING_CASH_SEED, pool, trader_account]`; no instruction creates it.
pub const CLEARING_CASH_SEED: &[u8] = b"clearing_cash";
/// `SettlementRate`, the sUSDaf rate reader and its guard: `[SETTLEMENT_RATE_SEED, vega_state]`.
pub const SETTLEMENT_RATE_SEED: &[u8] = b"settlement_rate";

// `SUSDAF_PROGRAM_ID` (with Vega's peers' IDs): the sUSDaf staking program
// this build trusts, written by programs/program-id-build.rs. A build input,
// not a config field, so no admin path can point the rate at another program.
// `VEGA_COMPLIANCE_PROGRAM_ID` is built in the same way: no client and
// no admin path names the registry whose records Vega reads.
include!(concat!(env!("OUT_DIR"), "/peer_program_ids.rs"));

#[cfg(test)]
mod tests;
