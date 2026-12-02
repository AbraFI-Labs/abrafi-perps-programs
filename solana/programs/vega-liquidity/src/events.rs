//! Events for indexing. Account state is authoritative. Append-only: a new
//! event goes last and an existing event's fields keep their order.

use anchor_lang::prelude::*;

use crate::instructions::{DrawReason, RepaySource, ReserveReason};
use crate::state::{
    AuctionMarketParams, DebtParams, LineParams, LotCloseReason, LotKind, PauseScope, Role,
};

#[event]
pub struct Initialized {
    pub config: Pubkey,
    pub admin: Pubkey,
    pub pause_authority: Pubkey,
    pub treasury: Pubkey,
    pub settlement_mint: Pubkey,
    pub settlement_token_program: Pubkey,
    pub vega_program: Pubkey,
    pub vega_caller: Pubkey,
    pub vega_vault_authority: Pubkey,
    pub vega_settlement_vault: Pubkey,
    pub interface_version: u16,
    pub ts: i64,
}

/// A role key was proposed; `proposed == Pubkey::default()` cancels.
#[event]
pub struct RoleProposed {
    pub role: Role,
    pub current: Pubkey,
    pub previous_pending: Pubkey,
    pub proposed: Pubkey,
    pub ts: i64,
}

#[event]
pub struct RoleChanged {
    pub role: Role,
    pub old: Pubkey,
    pub new: Pubkey,
    pub ts: i64,
}

#[event]
pub struct PauseChanged {
    pub scope: PauseScope,
    pub paused: bool,
    pub by: Pubkey,
    pub ts: i64,
}

#[event]
pub struct FeatureFlagsChanged {
    pub borrow_enabled: bool,
    pub auction_enabled: bool,
    pub liquidation_use_enabled: bool,
    pub previous_borrow_enabled: bool,
    pub previous_auction_enabled: bool,
    pub auto_repay_enabled: bool,
    pub previous_auto_repay_enabled: bool,
    pub ts: i64,
    // Appended after the original fields, so decoders of the earlier
    // layout keep reading them.
    pub reserve_enabled: bool,
    pub previous_reserve_enabled: bool,
    pub settle_reassess_enabled: bool,
    pub previous_settle_reassess_enabled: bool,
    pub previous_liquidation_use_enabled: bool,
}

#[event]
pub struct DebtParamsChanged {
    pub old: DebtParams,
    pub new: DebtParams,
    pub ts: i64,
}

#[event]
pub struct LineParamsChanged {
    pub old: LineParams,
    pub new: LineParams,
    pub ts: i64,
}

/// The pool's reservation-fee accumulator moved by `rate_bps * dt` (bps x
/// seconds): every unit reserved owes `rate_bps * dt / (10_000 * 31_536_000)`
/// for the interval. Emitted only when it moved.
#[event]
pub struct ReservationFeeAccrued {
    pub pool: Pubkey,
    pub accumulator_before: u128,
    pub accumulator_after: u128,
    pub rate_bps: u16,
    pub dt: u64,
    pub ts: i64,
}

/// The pool's rate accumulator moved by `rate_bps * dt` (bps x seconds):
/// every unit of drawn principal owes `rate_bps * dt / (10_000 * 31_536_000)`
/// for the interval.
#[event]
pub struct InterestAccrued {
    pub pool: Pubkey,
    pub accumulator_before: u128,
    pub accumulator_after: u128,
    pub rate_bps: u32,
    pub utilisation_bps: u16,
    pub dt: u64,
    pub ts: i64,
}

#[event]
pub struct DebtPoolInitialized {
    pub pool: Pubkey,
    pub mint: Pubkey,
    pub vault: Pubkey,
    pub pool_authority: Pubkey,
    pub pull_authority: Pubkey,
    pub ts: i64,
}

/// The treasury added `amount` of free cash. Totals are after the change.
#[event]
pub struct DebtPoolFunded {
    pub pool: Pubkey,
    pub amount: u64,
    pub cash_after: u64,
    pub total_debt_after: u64,
    pub ts: i64,
}

/// The treasury took `amount` of free cash out to `destination`.
#[event]
pub struct DebtPoolWithdrawn {
    pub pool: Pubkey,
    pub destination: Pubkey,
    pub amount: u64,
    pub cash_after: u64,
    pub total_debt_after: u64,
    pub ts: i64,
}

/// `amount` drawn into Vega's USDaf vault for `trader_account` by
/// `draw_line`. `utilisation_bps` and `rate_bps` are the pool's after the
/// loan.
#[event]
pub struct Borrowed {
    pub pool: Pubkey,
    pub trader_account: Pubkey,
    pub amount: u64,
    /// The record's principal after the loan.
    pub principal_after: u64,
    /// What the record owes after the loan, rounded up: principal,
    /// interest and reservation fee.
    pub debt_after: u64,
    pub cash_after: u64,
    pub utilisation_bps: u16,
    pub rate_bps: u32,
    pub reason: DrawReason,
    pub ts: i64,
    // Appended after the original fields, so decoders of the earlier
    // layout keep reading them.
    /// The record's funded, undrawn reservation after the loan.
    pub reserved: u64,
    /// The record's consumed capacity after the loan.
    pub consumed: u64,
}

/// Vega wrote the authorized limit and consent version of a line record
/// (`record` is created by the first one). Amounts are after the change.
#[event]
pub struct LineAuthorizationSet {
    pub record: Pubkey,
    pub trader_account: Pubkey,
    pub authorized_limit: u64,
    pub consent_seq: u64,
    pub consumed: u64,
    pub reserved: u64,
    pub ts: i64,
}

/// `amount` of the pool's unreserved cash was set aside for `record`.
/// Amounts are after the change.
#[event]
pub struct LineReserved {
    pub record: Pubkey,
    pub trader_account: Pubkey,
    pub amount: u64,
    pub reserved: u64,
    pub consumed: u64,
    pub authorized_limit: u64,
    pub total_reserved: u64,
    pub cash: u64,
    pub reason: ReserveReason,
    pub ts: i64,
}

/// `amount` of `record`'s reservation went back to the pool's free cash.
/// Amounts are after the change.
#[event]
pub struct LineReleased {
    pub record: Pubkey,
    pub trader_account: Pubkey,
    pub amount: u64,
    pub reserved: u64,
    pub released_never_drawn: u64,
    pub total_reserved: u64,
    pub ts: i64,
}

/// `paid` returned to the pool from Vega's USDaf vault: reservation fee,
/// then interest, then principal.
#[event]
pub struct Repaid {
    pub pool: Pubkey,
    pub trader_account: Pubkey,
    pub paid: u64,
    pub interest_part: u64,
    pub principal_part: u64,
    /// Everything the record still owes (principal, interest, fee), rounded up.
    pub debt_after: u64,
    pub cash_after: u64,
    pub source: RepaySource,
    pub ts: i64,
    // Appended after the original fields, so decoders of the earlier
    // layout keep reading them.
    /// Of `paid`, the reservation fee (paid before interest and principal).
    pub fee_part: u64,
}

/// A fully repaid record was closed and its rent returned to `rent_payer`.
#[event]
pub struct BorrowRecordClosed {
    pub record: Pubkey,
    pub trader_account: Pubkey,
    pub rent_payer: Pubkey,
    pub lamports: u64,
    pub ts: i64,
}

/// The admin created (`created`) or changed an auction market. `old` is all
/// zero on creation.
#[event]
pub struct AuctionMarketSet {
    pub market: Pubkey,
    pub collateral_mint: Pubkey,
    pub created: bool,
    pub old: AuctionMarketParams,
    pub new: AuctionMarketParams,
    pub ts: i64,
}

/// Vega opened a collateral lot. The first nine fields are the lot's terms;
/// the rest carry what an indexer needs after the lot account is closed.
#[event]
pub struct LotOpened {
    pub lot: Pubkey,
    pub trader_account: Pubkey,
    pub mint: Pubkey,
    pub kind: LotKind,
    pub target_proceeds: u64,
    pub quantity: u64,
    pub max_discount_bps: u16,
    pub ramp_secs: u32,
    pub opened_ts: i64,
    pub lot_id: u64,
    pub haircut_bps: u16,
    pub min_price_6dec: u64,
    pub expiry_ts: i64,
    pub liquidation_event: Pubkey,
    pub rent_payer: Pubkey,
}

/// A buyer bought `quantity` atoms of a lot for `payment` USDaf atoms.
/// `fee` and `keeper_reward` are always 0: neither is charged on a
/// collateral sale.
#[event]
pub struct LotFilled {
    pub lot: Pubkey,
    pub buyer: Pubkey,
    pub quantity: u64,
    pub payment: u64,
    /// Discounted price, USD per whole token with 6 decimals.
    pub unit_price: u64,
    pub discount_bps: u16,
    /// The oracle price Vega read, USD per whole token with 6 decimals.
    pub oracle_price: u64,
    pub oracle_ts: i64,
    pub fee: u64,
    pub keeper_reward: u64,
    pub lot_id: u64,
    pub trader_account: Pubkey,
    /// The lot's totals after this fill.
    pub quantity_sold: u64,
    pub proceeds_total: u64,
    pub ts: i64,
}

/// A lot was closed and its rent returned to its payer.
#[event]
pub struct LotClosed {
    pub lot: Pubkey,
    pub trader_account: Pubkey,
    pub mint: Pubkey,
    pub lot_id: u64,
    pub reason: LotCloseReason,
    pub quantity_sold: u64,
    pub proceeds_total: u64,
}

/// A lot became a liquidation lot, keeping its opening time and curve.
#[event]
pub struct LotConverted {
    pub lot: Pubkey,
    pub lot_id: u64,
    pub liquidation_event: Pubkey,
    pub target_proceeds: u64,
    pub quantity: u64,
}

/// The admin set the two forced-sale fees.
#[event]
pub struct SaleFeesChanged {
    pub sale_liquidation_fee_bps: u16,
    pub auction_fee_bps: u16,
    pub previous_sale_liquidation_fee_bps: u16,
    pub previous_auction_fee_bps: u16,
    pub ts: i64,
}

/// A forced sale's auction fee entered the debt pool.
#[event]
pub struct AuctionFeeReceived {
    pub pool: Pubkey,
    pub trader_account: Pubkey,
    pub amount: u64,
    pub cash_after: u64,
    pub ts: i64,
}

/// Part of a written-off loss came back into the debt pool: the sale of
/// collateral a liquidation had recovered paid it.
#[event]
pub struct LenderLossRecovered {
    pub pool: Pubkey,
    pub trader_account: Pubkey,
    pub amount: u64,
    /// What the line's record still has written off.
    pub lender_loss_left: u64,
    pub total_lender_loss: u64,
    pub cash_after: u64,
    pub ts: i64,
}

/// A liquidation wrote off what a trader's line still owed after all of its
/// collateral was sold.
#[event]
pub struct LenderLossRecorded {
    pub pool: Pubkey,
    pub trader_account: Pubkey,
    pub principal: u64,
    pub interest: u64,
    pub fee: u64,
    pub released: u64,
    pub debt_after: u64,
    pub total_lender_loss: u64,
    pub ts: i64,
}
