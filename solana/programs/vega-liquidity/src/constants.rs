//! Seeds, scales and safety bounds. Business values (rates, limits, discounts)
//! are config set by the admin, never constants here; the only exception is
//! the 50% kink, which is a decided business rule.

// `VEGA_PROGRAM_ID`: Vega's ID for this build, written by
// programs/program-id-build.rs. It is a build input, not a config field, so no
// admin path can redirect the trusted caller to another program.
include!(concat!(env!("OUT_DIR"), "/peer_program_ids.rs"));

// ---- Seeds (this program) ----
pub const CONFIG_SEED: &[u8] = b"config";
pub const DEBT_POOL_SEED: &[u8] = b"debt_pool";
pub const POOL_AUTHORITY_SEED: &[u8] = b"pool_authority";
pub const POOL_VAULT_SEED: &[u8] = b"pool_vault";
pub const BORROW_RECORD_SEED: &[u8] = b"borrow";
pub const AUCTION_MARKET_SEED: &[u8] = b"auction_market";
pub const COLLATERAL_LOT_SEED: &[u8] = b"collateral_lot";
pub const PULL_AUTHORITY_SEED: &[u8] = b"pull_authority";

// ---- Seeds (Vega program) ----
/// Vega's data-less PDA that signs every Vega -> vega-liquidity CPI.
pub const VEGA_LIQUIDITY_CALLER_SEED: &[u8] = b"liquidity_caller";
/// Vega's custody PDA that owns its vault token accounts. PROPOSED: current
/// Vega code uses `["vault_authority"]`; the target spec proposes adding the
/// mint (an open question).
pub const VEGA_VAULT_AUTHORITY_SEED: &[u8] = b"vault_authority";

// ---- Vega account shapes ----
/// Anchor discriminator of Vega's `TraderAccount`:
/// `sha256("account:TraderAccount")[..8]` (pinned in `caller/tests.rs`).
/// This program does not depend on the Vega crate, so the shape is copied.
pub const VEGA_TRADER_ACCOUNT_DISCRIMINATOR: [u8; 8] = [111, 222, 42, 107, 177, 76, 38, 149];
/// `TraderAccount::LEN` in Vega (`programs/vega/src/state/root.rs`): every
/// trader account is allocated at exactly this size. A layout change in Vega
/// makes borrows fail closed until this value is updated with it.
pub const VEGA_TRADER_ACCOUNT_LEN: usize = 107;
/// Vega's root PDA seed (`VEGA_STATE_SEED` in Vega).
pub const VEGA_STATE_SEED: &[u8] = b"vega";
/// Vega's collateral registry entry: `[seed, vega_state, mint]` under Vega.
pub const VEGA_COLLATERAL_ASSET_SEED: &[u8] = b"collateral_asset";
/// `sha256("account:CollateralAsset")[..8]` (pinned in `caller/tests.rs`;
/// Vega checks the shape below against its own type).
pub const VEGA_COLLATERAL_ASSET_DISCRIMINATOR: [u8; 8] = [254, 180, 112, 90, 72, 6, 245, 149];
/// `CollateralAsset::LEN` in Vega.
pub const VEGA_COLLATERAL_ASSET_LEN: usize = 335;
/// Byte offset of `haircut_bps` (u16, little-endian) in Vega's
/// `CollateralAsset`: discriminator, version, root, mint, token program,
/// decimals, status.
pub const VEGA_COLLATERAL_ASSET_HAIRCUT_OFFSET: usize = 8 + 1 + 32 + 32 + 32 + 1 + 1;

// ---- Versions ----
pub const ACCOUNT_VERSION: u8 = 1;
/// CPI interface version written at `initialize`. 3: `FillLotArgs` carries
/// Vega's `vega_unpaused_ts`.
pub const INTERFACE_VERSION: u16 = 3;

// ---- Scales ----
/// Fixed-point scale for utilisation.
pub const WAD: u128 = 1_000_000_000_000_000_000;
pub const BPS_DENOMINATOR: u64 = 10_000;
/// 365-day year: interest is ACT/365 on `Clock` unix time (owner decision).
pub const SECONDS_PER_YEAR: u64 = 31_536_000;
/// bps x seconds in one year at 100%: interest on `principal` for an
/// accumulator growth `d` (bps x seconds) is `principal * d / INTEREST_DENOMINATOR`.
pub const INTEREST_DENOMINATOR: u128 = (BPS_DENOMINATOR as u128) * (SECONDS_PER_YEAR as u128);
/// Decimals of the settlement mint. The internal unit stays 6 decimals; a
/// settlement token of another precision would be converted at the token edges.
pub const SETTLEMENT_DECIMALS: u8 = 6;

// ---- Business default ----
/// Rates are flat up to 50% utilisation, then linear (decided 28 Oct).
pub const DEFAULT_KINK_UTILISATION_BPS: u16 = 5_000;

// ---- Safety bounds (PROPOSED values; they cap damage from a bad parameter) ----
/// Highest annual borrow rate the curve may reach: base + slope must not
/// exceed it, so no utilisation can push the rate above 100% a year. Same
/// bound as the debt-interest curve (`MAX_INTEREST_BPS`).
pub const MAX_RATE_BPS: u32 = 10_000;
/// Largest `min_borrow`: 1 USDaf. A remaining loss below `min_borrow` is not
/// drawn and stays pending until it grows or a deposit pays it, so the bound
/// caps how much loss can wait that way.
pub const MAX_MIN_BORROW: u64 = 1_000_000;
/// Highest annual reservation fee: 100% of the reserved amount a year.
pub const MAX_RESERVATION_FEE_BPS: u16 = 10_000;
/// Highest auction discount a market may ramp to: 20%.
pub const MAX_AUCTION_DISCOUNT_BPS: u16 = 2_000;
/// Highest value of either forced-sale fee (`set_sale_fees`), in bps: a
/// bound on a mistaken setting, not a proposed value (both start at 0).
pub const MAX_SALE_FEE_BPS: u16 = 1_000;
/// Shortest auction ramp: a minute, so the discount cannot jump to its
/// maximum within a few slots.
pub const MIN_AUCTION_RAMP_SECS: u32 = 60;
/// Longest auction ramp: a day, so a forced sale reaches its full discount
/// while the loss it covers is still current.
pub const MAX_AUCTION_RAMP_SECS: u32 = 86_400;
/// Highest collateral mint decimals the pricing math accepts.
pub const MAX_COLLATERAL_DECIMALS: u8 = 9;
/// Highest price (USD per whole token, 6 decimals) the pricing math accepts;
/// the same bound as Vega's oracle.
pub const MAX_PRICE_6DEC: u64 = 1_000_000_000_000_000;
/// Longest single accrual interval the accrual tests cover (100 years). Not
/// enforced: past it the checked math fails closed with `MathOverflow`.
pub const MAX_ACCRUAL_SECONDS: u64 = 100 * SECONDS_PER_YEAR;
