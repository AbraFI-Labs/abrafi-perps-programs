use super::*;
use crate::constants::SECONDS_PER_YEAR;
use crate::instructions::DrawReason;
use crate::state::{DebtParams, LineParams};

fn config() -> LiquidityConfig {
    LiquidityConfig {
        version: 1,
        bump: 255,
        admin: Pubkey::new_unique(),
        pending_admin: Pubkey::default(),
        pause_authority: Pubkey::new_unique(),
        pending_pause_authority: Pubkey::default(),
        treasury: Pubkey::new_unique(),
        pending_treasury: Pubkey::default(),
        settlement_mint: Pubkey::new_unique(),
        settlement_token_program: Pubkey::new_unique(),
        vega_caller: Pubkey::new_unique(),
        vega_vault_authority: Pubkey::new_unique(),
        vega_settlement_vault: Pubkey::new_unique(),
        interface_version: 1,
        global_paused: false,
        debt_paused: false,
        auction_paused: false,
        borrow_enabled: true,
        auction_enabled: false,
        liquidation_use_enabled: false,
        debt_params: DebtParams {
            base_rate_bps: 500,
            slope_bps: 2_000,
            kink_utilisation_bps: 5_000,
            min_borrow: 1_000,
            max_debt_per_record: 0,
        },
        auto_repay_enabled: false,
        reserve_enabled: false,
        settle_reassess_enabled: true,
        line_params: LineParams::default(),
        sale_liquidation_fee_bps: 0,
        auction_fee_bps: 0,
        auctions_resumed_ts: 0,
        reserved: [0; 94],
    }
}

fn pool(cash: u64, principal: u64, last: i64) -> DebtPool {
    DebtPool {
        version: 1,
        bump: 255,
        authority_bump: 254,
        config: Pubkey::new_unique(),
        mint: Pubkey::new_unique(),
        vault: Pubkey::new_unique(),
        cash,
        total_principal: principal,
        total_accrued_interest: 0,
        rate_accumulator: 0,
        last_accrual_ts: last,
        total_borrowed: 0,
        total_repaid_principal: 0,
        total_interest_repaid: 0,
        total_funded: cash,
        total_withdrawn: 0,
        total_interest_accrued: 0,
        pull_authority_bump: 253,
        total_reserved: 0,
        total_consumed: 0,
        fee_accumulator: 0,
        fee_last_ts: 0,
        total_fee_accrued: 0,
        total_fee_repaid: 0,
        total_lender_loss: 0,
        total_auction_fees: 0,
        total_lender_loss_recovered: 0,
        reserved: [0; 47],
    }
}

fn record(pool: Pubkey, trader: Pubkey, principal: u64) -> BorrowRecord {
    BorrowRecord {
        version: 1,
        pool,
        trader_account: trader,
        principal_outstanding: principal,
        accrued_interest: 0,
        interest_remainder: 0,
        accumulator_checkpoint: 0,
        last_accrual_ts: 0,
        total_borrowed: principal,
        total_principal_repaid: 0,
        total_interest_paid: 0,
        opened_ts: 0,
        rent_payer: Pubkey::new_unique(),
        bump: 255,
        authorized_limit: 0,
        consent_seq: 0,
        reserved: 0,
        consumed: 0,
        released_never_drawn: 0,
        fee_owed: 0,
        fee_remainder: 0,
        fee_checkpoint: 0,
        total_fee_paid: 0,
        lender_loss_recorded: 0,
        reserved_tail: [0; 32],
    }
}

fn vault(amount: u64) -> TokenAccountInfo {
    TokenAccountInfo {
        mint: Pubkey::new_unique(),
        owner: Pubkey::new_unique(),
        amount,
        state: ACCOUNT_STATE_INITIALIZED,
        delegate: None,
        delegated_amount: 0,
    }
}

fn code<T: std::fmt::Debug>(r: Result<T>) -> u32 {
    match r.unwrap_err() {
        Error::AnchorError(e) => e.error_code_number,
        e => panic!("{e:?}"),
    }
}

fn c(e: LiquidityError) -> u32 {
    u32::from(e)
}

// ------------------------------------------------------------ line twins

/// A line in the state every quote below starts from: reservations and
/// borrowing open, 10% flat interest, 10% reservation fee, min draw 1_000,
/// a record authorized to 1 USDaf under consent 3 with 400_000 reserved,
/// accrued at time 0; quoted half a year later.
struct LineCase {
    config: LiquidityConfig,
    pool: DebtPool,
    pool_key: Pubkey,
    trader: Pubkey,
    record: BorrowRecord,
    version: u16,
    consent_seq: u64,
    reason: DrawReason,
    vault: TokenAccountInfo,
    now: i64,
}

const HALF_YEAR: i64 = SECONDS_PER_YEAR as i64 / 2;

impl LineCase {
    fn new() -> Self {
        let mut config = config();
        config.reserve_enabled = true;
        config.debt_params.base_rate_bps = 1_000;
        config.debt_params.slope_bps = 0;
        config.line_params.reservation_fee_bps = 1_000;
        let pool_key = Pubkey::new_unique();
        let trader = Pubkey::new_unique();
        let mut pool = pool(10_000_000, 0, 0);
        let mut record = record(pool_key, trader, 0);
        DebtPool::record_authorize(&mut record, 1_000_000, 3, false).unwrap();
        pool.record_reserve(&mut record, 400_000, &config.line_params)
            .unwrap();
        LineCase {
            config,
            vault: vault(pool.cash),
            pool,
            pool_key,
            trader,
            record,
            version: 1,
            consent_seq: 3,
            reason: DrawReason::SettlementLoss,
            now: HALF_YEAR,
        }
    }

    fn reserve(&self, amount: u64) -> Result<LineQuote> {
        reserve_quote(
            &self.config,
            &self.pool_key,
            &self.pool,
            &self.trader,
            &self.record,
            self.version,
            amount,
            self.consent_seq,
            self.now,
        )
    }

    fn release(&self, amount: u64) -> Result<LineQuote> {
        release_quote(
            &self.config,
            &self.pool_key,
            &self.pool,
            &self.trader,
            &self.record,
            self.version,
            amount,
            self.now,
        )
    }

    fn draw(&self, amount: u64) -> Result<LineQuote> {
        draw_quote(
            &self.config,
            &self.pool_key,
            &self.pool,
            &self.trader,
            &self.record,
            self.version,
            amount,
            self.consent_seq,
            self.reason,
            &self.vault,
            self.now,
        )
    }

    /// Runs `change` on copies after accruing to `now`, as a handler does.
    fn applied(
        &self,
        change: impl FnOnce(&mut DebtPool, &mut BorrowRecord) -> Result<()>,
    ) -> (DebtPool, BorrowRecord) {
        let (mut p, mut r) = (self.pool.clone(), self.record.clone());
        p.accrue_line(self.now, &self.config).unwrap();
        change(&mut p, &mut r).unwrap();
        (p, r)
    }
}

fn assert_quote_is(q: &LineQuote, p: &DebtPool, r: &BorrowRecord) {
    assert_eq!(
        q.record,
        LineState {
            authorized_limit: r.authorized_limit,
            reserved: r.reserved,
            consumed: r.consumed,
            released_never_drawn: r.released_never_drawn,
            principal_outstanding: r.principal_outstanding,
            owed: p.record_owed(r).unwrap(),
        }
    );
    assert_eq!(
        q.pool,
        PoolLineState {
            cash: p.cash,
            total_reserved: p.total_reserved,
            total_principal: p.total_principal,
            total_consumed: p.total_consumed,
        }
    );
    assert_eq!(q.accrual.accumulator_after, p.rate_accumulator);
    assert_eq!(q.fee_accrual.accumulator_after, p.fee_accumulator);
}

#[test]
fn reserve_quote_matches_the_ledger() {
    let k = LineCase::new();
    let q = k.reserve(250_000).unwrap();
    let line = k.config.line_params;
    let (p, r) = k.applied(|p, r| p.record_reserve(r, 250_000, &line));
    assert_quote_is(&q, &p, &r);
    assert_eq!(
        (q.record.reserved, q.pool.total_reserved),
        (650_000, 650_000)
    );
    // The fee on the old reservation is charged to now: 400_000 * 5%.
    assert_eq!(q.record.owed, 20_000);
    assert_eq!(q.fee_accrual.rate_bps, 1_000);
}

#[test]
fn reserve_refusals_have_their_codes_in_order() {
    // Every check fails at first; fixing them one at a time shows each code.
    let mut k = LineCase::new();
    k.version = 2;
    k.record.trader_account = Pubkey::new_unique();
    k.consent_seq = 2;
    k.config.reserve_enabled = false;
    k.config.debt_paused = true;
    assert_eq!(
        code(k.reserve(0)),
        c(LiquidityError::InterfaceVersionMismatch)
    );
    k.version = 1;
    assert_eq!(code(k.reserve(0)), c(LiquidityError::RecordMismatch));
    k.record.trader_account = k.trader;
    assert_eq!(code(k.reserve(0)), c(LiquidityError::StaleConsent));
    k.consent_seq = 3;
    assert_eq!(code(k.reserve(0)), c(LiquidityError::Paused));
    k.config.debt_paused = false;
    k.config.borrow_enabled = false;
    assert_eq!(code(k.reserve(0)), c(LiquidityError::BorrowDisabled));
    k.config.borrow_enabled = true;
    let rate = k.config.debt_params.base_rate_bps;
    k.config.debt_params.base_rate_bps = 0;
    assert_eq!(code(k.reserve(0)), c(LiquidityError::InvalidRateParams));
    k.config.debt_params.base_rate_bps = rate;
    assert_eq!(code(k.reserve(0)), c(LiquidityError::ReserveDisabled));
    k.config.reserve_enabled = true;
    assert_eq!(code(k.reserve(0)), c(LiquidityError::ZeroAmount));
    // 400_000 already reserved under a 1_000_000 limit.
    assert_eq!(
        code(k.reserve(600_001)),
        c(LiquidityError::AuthorizationExceeded)
    );
    k.config.line_params.max_line_per_record = 500_000;
    assert_eq!(
        code(k.reserve(100_001)),
        c(LiquidityError::DebtLimitExceeded)
    );
    k.config.line_params.max_line_per_record = 0;
    k.pool.cash = 500_000;
    assert_eq!(
        code(k.reserve(100_001)),
        c(LiquidityError::PoolCapacityExceeded)
    );
    k.reserve(100_000).unwrap();
    // Released capacity counts while re-reservation is off.
    k.record.released_never_drawn = 500_000;
    k.pool.cash = 10_000_000;
    assert_eq!(
        code(k.reserve(100_001)),
        c(LiquidityError::AuthorizationExceeded)
    );
    k.config.line_params.re_reserve_released = true;
    k.reserve(600_000).unwrap();
}

#[test]
fn release_quote_matches_the_ledger_and_is_never_paused() {
    let mut k = LineCase::new();
    let q = k.release(150_000).unwrap();
    let (p, r) = k.applied(|p, r| p.record_release(r, 150_000, false));
    assert_quote_is(&q, &p, &r);
    assert_eq!(
        (
            q.record.reserved,
            q.record.released_never_drawn,
            q.pool.total_reserved
        ),
        (250_000, 150_000, 250_000)
    );
    // No pause or flag blocks a release, and a stale consent does not either.
    k.config.global_paused = true;
    k.config.debt_paused = true;
    k.config.reserve_enabled = false;
    k.config.borrow_enabled = false;
    k.consent_seq = 0;
    let q = k.release(400_000).unwrap();
    assert_eq!(q.record.reserved, 0);
    // Paused: the quote accrues nothing for the paused span.
    assert_eq!(q.fee_accrual.rate_bps, 0);
    assert_eq!(q.record.owed, 0);
}

#[test]
fn release_refusals_have_their_codes_in_order() {
    let mut k = LineCase::new();
    k.version = 2;
    k.record.pool = Pubkey::new_unique();
    assert_eq!(
        code(k.release(0)),
        c(LiquidityError::InterfaceVersionMismatch)
    );
    k.version = 1;
    assert_eq!(code(k.release(0)), c(LiquidityError::RecordMismatch));
    k.record.pool = k.pool_key;
    assert_eq!(code(k.release(0)), c(LiquidityError::ZeroAmount));
    assert_eq!(
        code(k.release(400_001)),
        c(LiquidityError::ReservationExceeded)
    );
    k.release(400_000).unwrap();
}

#[test]
fn draw_quote_matches_the_ledger() {
    let k = LineCase::new();
    let q = k.draw(300_000).unwrap();
    let (p, r) = k.applied(|p, r| p.record_draw(r, 300_000));
    assert_quote_is(&q, &p, &r);
    assert_eq!(
        (
            q.record.reserved,
            q.record.principal_outstanding,
            q.record.consumed
        ),
        (100_000, 300_000, 300_000)
    );
    assert_eq!(
        (
            q.pool.cash,
            q.pool.total_principal,
            q.pool.total_consumed,
            q.pool.total_reserved
        ),
        (9_700_000, 300_000, 300_000, 100_000)
    );
    // Owed: the new principal plus the fee on the reservation to now.
    assert_eq!(q.record.owed, 300_000 + 20_000);
}

#[test]
fn draw_refusals_have_their_codes_in_order() {
    let mut k = LineCase::new();
    k.version = 2;
    k.vault.state = 2; // frozen
    k.record.trader_account = Pubkey::new_unique();
    k.consent_seq = 4;
    k.config.borrow_enabled = false;
    assert_eq!(code(k.draw(0)), c(LiquidityError::InterfaceVersionMismatch));
    k.version = 1;
    assert_eq!(code(k.draw(0)), c(LiquidityError::InvalidTokenAccount));
    k.vault.state = ACCOUNT_STATE_INITIALIZED;
    k.vault.amount = k.pool.cash - 1;
    assert_eq!(code(k.draw(0)), c(LiquidityError::PoolVaultShort));
    k.vault.amount = k.pool.cash;
    assert_eq!(code(k.draw(0)), c(LiquidityError::RecordMismatch));
    k.record.trader_account = k.trader;
    assert_eq!(code(k.draw(0)), c(LiquidityError::StaleConsent));
    k.consent_seq = 3;
    assert_eq!(code(k.draw(0)), c(LiquidityError::BorrowDisabled));
    k.config.borrow_enabled = true;
    // A liquidation draw also needs the liquidation hook (on hold).
    k.reason = DrawReason::LiquidationLoss;
    assert_eq!(code(k.draw(0)), c(LiquidityError::OnHold));
    k.config.liquidation_use_enabled = true;
    assert_eq!(code(k.draw(0)), c(LiquidityError::ZeroAmount));
    k.config.liquidation_use_enabled = false;
    k.reason = DrawReason::SettlementLoss;
    assert_eq!(code(k.draw(0)), c(LiquidityError::ZeroAmount));
    // min_borrow is 1_000.
    assert_eq!(code(k.draw(999)), c(LiquidityError::BelowMinBorrow));
    k.draw(1_000).unwrap();
    assert_eq!(
        code(k.draw(400_001)),
        c(LiquidityError::ReservationExceeded)
    );
    // A pool whose reservations exceed its cash (a broken invariant) refuses.
    k.pool.cash = 300_000;
    k.vault.amount = 300_000;
    assert_eq!(
        code(k.draw(300_001)),
        c(LiquidityError::InsufficientPoolCash)
    );
}

#[test]
fn the_last_dust_of_a_reservation_can_be_drawn_below_min_borrow() {
    let mut k = LineCase::new();
    k.record.reserved = 500;
    k.pool.total_reserved = 500;
    assert_eq!(code(k.draw(499)), c(LiquidityError::BelowMinBorrow));
    let q = k.draw(500).unwrap();
    assert_eq!((q.record.reserved, q.record.consumed), (0, 500));
}

#[test]
fn a_new_consent_and_a_global_pause_in_the_refusal_order() {
    let mut k = LineCase::new();
    // A newer consent rewrites A and the sequence; quotes must name it.
    DebtPool::record_authorize(&mut k.record, 2_000_000, 7, false).unwrap();
    assert_eq!(
        (k.record.authorized_limit, k.record.consent_seq),
        (2_000_000, 7)
    );
    assert_eq!(code(k.reserve(1_000_000)), c(LiquidityError::StaleConsent));
    assert_eq!(code(k.draw(1_000)), c(LiquidityError::StaleConsent));
    k.consent_seq = 7;
    // The global pause refuses both (after binding and consent), whatever the flags.
    k.config.global_paused = true;
    assert_eq!(code(k.reserve(1_000_000)), c(LiquidityError::Paused));
    assert_eq!(code(k.draw(1_000)), c(LiquidityError::Paused));
    k.record.pool = Pubkey::new_unique();
    assert_eq!(
        code(k.reserve(1_000_000)),
        c(LiquidityError::RecordMismatch)
    );
    assert_eq!(code(k.draw(1_000)), c(LiquidityError::RecordMismatch));
    k.record.pool = k.pool_key;
    k.config.global_paused = false;
    // The larger limit now has room: 400_000 reserved + 1_600_000.
    let q = k.reserve(1_600_000).unwrap();
    assert_eq!(
        (q.record.reserved, q.record.authorized_limit),
        (2_000_000, 2_000_000)
    );
    assert_eq!(
        code(k.reserve(1_600_001)),
        c(LiquidityError::AuthorizationExceeded)
    );
    k.draw(1_000).unwrap();
}
