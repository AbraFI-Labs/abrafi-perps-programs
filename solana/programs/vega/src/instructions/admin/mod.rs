//! Governance and authority instructions: protocol config and roles, funding publishers,
//! pauses and the pause key, the fee wallet, rate cap, collateral registry, copy pause,
//! trader-account cap, market rules and protocol risk
//! caps, and (for now) the USDaf deposit.
pub mod clearing_funding_state;
pub mod pauses;
// Crate-private, as it was at the crate root: making it `pub` would widen the
// crate's public API.
pub mod accept_role;
pub mod add_collateral_asset;
pub mod agent;
pub mod clearing_funding_debt_domain_controls;
#[cfg(test)]
mod clearing_funding_debt_domain_controls_tests;
pub(crate) mod clearing_funding_rate_cap;
pub mod initialize_cash_pool;
pub mod list_funding_market;
pub mod market_rules_admin;
pub mod pause;
pub mod propose_role;
pub mod protocol;
#[cfg(feature = "borrow-auction")]
pub mod remove_collateral_asset;
pub mod revoke_pause_authority;
#[cfg(feature = "borrow-auction")]
pub mod set_collateral_margin;
pub mod set_collateral_status;
pub mod set_copy_paused;
#[cfg(feature = "borrow-auction")]
pub mod set_credit_line_settings;
pub mod set_fee_wallet;
pub mod set_trader_account_cap;
pub mod settlement_rate;
pub mod update_collateral_asset;
