//! Debt-pool invariants I1-I5 over random sequences of the ledger methods
//! (fund, withdraw, principal lent directly with the test-only
//! `record_borrow`, repay, accrue, donations, a backwards clock): the
//! interest and repayment arithmetic, independent of the credit line.
//!
//! The second property runs the credit line (authorize, reserve, release,
//! draw, repay, accrue, pause, fee change) through the preflight twins and
//! the same ledger methods, and checks line invariants 1-4 after every
//! step. A refused quote must give a code that some failing check explains:
//! either the ledger's own refusal on the same state, or a gate the ledger
//! does not check (pause, reserve flag, stale consent, `min_borrow`) that
//! fails for that call. Which of several failing checks wins is the quote's
//! order, pinned in `preflight/tests.rs`, not here. With no gate failing the
//! code must be the ledger's. `min_reserve_step` is random and never a gate:
//! this program stores it for Vega and does not enforce it.
//! (1) per record `0 <= P <= C <= A` and `C + R (+ Q while re-reservation is
//!    off) <= A`. (2) the pool's reserved, principal and consumed totals are
//!    the sums over records. (3) `total_reserved <= cash <= vault`. (4) pool
//!    conservation: `cash + principal - lender loss == funded - withdrawn +
//!    interest repaid + fee repaid`, and lifetime fee and interest accrued
//!    are what was repaid plus what records still hold.
//!
//! I1 vault >= cash. I2 the pool's principal and accrued interest are the
//!    sums over its records. I3 cash + booked debt + withdrawn ==
//!    funded + interest accrued, exactly (interest is whole atoms; the
//!    sub-atom remainder stays on the record). I4 the rate accumulator and
//!    the accrual clock never fall. I5 each record's debt >= its principal;
//!    a cleared record holds nothing.

use super::*;
use crate::constants::MAX_RATE_BPS;
use crate::preflight::{draw_quote, release_quote, reserve_quote, LineQuote};
use crate::token::{TokenAccountInfo, ACCOUNT_STATE_INITIALIZED};
use proptest::prelude::*;

#[derive(Clone, Debug)]
enum Op {
    Fund(u64),
    Withdraw(u64),
    Borrow(usize, u64),
    Repay(usize, u64),
    Accrue(u64),
    ClockBack(u64),
    Donate(u64),
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        (1u64..=1_000_000_000_000).prop_map(Op::Fund),
        (1u64..=1_000_000_000_000).prop_map(Op::Withdraw),
        (0usize..3, 1u64..=500_000_000_000).prop_map(|(r, x)| Op::Borrow(r, x)),
        (0usize..3, 1u64..=600_000_000_000).prop_map(|(r, x)| Op::Repay(r, x)),
        (0u64..=7 * 24 * 3_600).prop_map(Op::Accrue),
        (1u64..=3_600).prop_map(Op::ClockBack),
        (1u64..=1_000_000).prop_map(Op::Donate),
    ]
}

fn config(base: u32, slope: u32, min_borrow: u64) -> LiquidityConfig {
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
            base_rate_bps: base,
            slope_bps: slope,
            kink_utilisation_bps: 5_000,
            min_borrow,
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

fn empty_pool(config: Pubkey) -> DebtPool {
    DebtPool {
        version: 1,
        bump: 255,
        authority_bump: 254,
        config,
        mint: Pubkey::new_unique(),
        vault: Pubkey::new_unique(),
        cash: 0,
        total_principal: 0,
        total_accrued_interest: 0,
        rate_accumulator: 0,
        last_accrual_ts: 0,
        total_borrowed: 0,
        total_repaid_principal: 0,
        total_interest_repaid: 0,
        total_funded: 0,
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

fn new_record(pool: Pubkey, trader: Pubkey) -> BorrowRecord {
    BorrowRecord {
        version: 1,
        pool,
        trader_account: trader,
        principal_outstanding: 0,
        accrued_interest: 0,
        interest_remainder: 0,
        accumulator_checkpoint: 0,
        last_accrual_ts: 0,
        total_borrowed: 0,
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

fn vault_info(amount: u64) -> TokenAccountInfo {
    TokenAccountInfo {
        mint: Pubkey::default(),
        owner: Pubkey::default(),
        amount,
        state: ACCOUNT_STATE_INITIALIZED,
        delegate: None,
        delegated_amount: 0,
    }
}

proptest! {
    #[test]
    fn debt_pool_invariants_hold_over_random_sequences(
        base in 1u32..=MAX_RATE_BPS,
        slope_frac in 0u32..=10_000,
        min_borrow in 1u64..=1_000_000,
        ops in proptest::collection::vec(op_strategy(), 1..80),
    ) {
        let slope = (MAX_RATE_BPS - base) * slope_frac / 10_000;
        let cfg = config(base, slope, min_borrow);
        let pool_key = Pubkey::new_unique();
        let mut pool = empty_pool(Pubkey::new_unique());
        let traders = [Pubkey::new_unique(), Pubkey::new_unique(), Pubkey::new_unique()];
        let mut records: [Option<BorrowRecord>; 3] = [None, None, None];
        // The vault balance a real token program would hold.
        let mut vault: u64 = 0;
        let mut now: i64 = 0;

        for op in ops {
            let (acc_before, last_before) = (pool.rate_accumulator, pool.last_accrual_ts);
            match op {
                Op::Fund(x) => {
                    pool.accrue(now, &cfg.debt_params, false).unwrap();
                    pool.record_fund(x).unwrap();
                    vault += x;
                }
                Op::Withdraw(x) => {
                    pool.accrue(now, &cfg.debt_params, false).unwrap();
                    let before = format!("{pool:?}");
                    if x > pool.cash {
                        prop_assert!(pool.record_withdraw(x).is_err());
                        prop_assert_eq!(format!("{pool:?}"), before);
                        continue;
                    }
                    pool.require_vault_covers_cash(vault).unwrap();
                    pool.record_withdraw(x).unwrap();
                    vault -= x;
                }
                Op::Borrow(r, x) => {
                    // Below the minimum or more than the free cash: skipped.
                    if x < min_borrow || x > pool.free_cash().unwrap() {
                        continue;
                    }
                    pool.accrue(now, &cfg.debt_params, false).unwrap();
                    let checkpoint = pool.rate_accumulator;
                    let rec = records[r].get_or_insert_with(|| {
                        let mut n = new_record(pool_key, traders[r]);
                        n.accumulator_checkpoint = checkpoint;
                        n
                    });
                    let debt_before = pool.record_debt(rec).unwrap();
                    pool.record_borrow(rec, x).unwrap();
                    prop_assert_eq!(pool.record_debt(rec).unwrap(), debt_before + x);
                    vault -= x;
                }
                Op::Repay(r, x) => {
                    let Some(rec) = records[r].as_mut() else { continue };
                    pool.accrue(now, &cfg.debt_params, false).unwrap();
                    let debt = pool.record_debt(rec).unwrap();
                    let pay = x.min(debt);
                    let principal_before = rec.principal_outstanding;
                    let o = pool.record_repay(rec, pay).unwrap();
                    prop_assert_eq!(o.interest_part + o.principal_part, pay);
                    // Interest first.
                    prop_assert!(o.principal_part == 0 || o.interest_part == debt - principal_before);
                    // A payment clears exactly the debt it pays.
                    prop_assert_eq!(debt - o.debt_after, pay);
                    vault += pay;
                    if o.closed {
                        prop_assert_eq!(pay, debt);
                        prop_assert_eq!((rec.accrued_interest, rec.principal_outstanding, o.debt_after), (0, 0, 0));
                        records[r] = None;
                    }
                }
                Op::Accrue(dt) => {
                    now += dt as i64;
                    pool.accrue(now, &cfg.debt_params, false).unwrap();
                }
                Op::ClockBack(back) => {
                    let before = format!("{pool:?}");
                    pool.accrue(now - back as i64, &cfg.debt_params, false).unwrap();
                    prop_assert_eq!(format!("{pool:?}"), before);
                }
                Op::Donate(x) => {
                    // Tokens sent straight to the vault change no books.
                    let before = format!("{pool:?}");
                    vault += x;
                    prop_assert_eq!(format!("{pool:?}"), before);
                }
            }

            // I1
            prop_assert!(vault >= pool.cash);
            // I2
            let accrued: u64 = records.iter().flatten().map(|r| r.accrued_interest).sum();
            prop_assert_eq!(accrued, pool.total_accrued_interest);
            // I3
            // Rearranged so withdrawn interest (withdrawn > funded) cannot underflow.
            let lhs = pool.cash as u128 + pool.total_debt().unwrap() as u128 + pool.total_withdrawn as u128;
            let rhs = pool.total_funded as u128 + pool.total_interest_accrued as u128;
            prop_assert_eq!(lhs, rhs);
            prop_assert_eq!(pool.total_interest_accrued, pool.total_interest_repaid + pool.total_accrued_interest);
            // I4
            prop_assert!(pool.rate_accumulator >= acc_before);
            prop_assert!(pool.last_accrual_ts >= last_before);
            // I5
            for rec in records.iter().flatten() {
                prop_assert!(pool.record_debt(rec).unwrap() >= rec.principal_outstanding);
                prop_assert!(pool.record_debt(rec).unwrap() > 0);
            }
            // Lifetime totals reconcile with the records.
            let principal: u128 = records.iter().flatten().map(|r| r.principal_outstanding as u128).sum();
            prop_assert_eq!(
                pool.total_borrowed as u128 - pool.total_repaid_principal as u128,
                principal
            );
            prop_assert_eq!(pool.total_principal as u128, principal);
        }
    }
}

#[derive(Clone, Debug)]
enum LineOp {
    Fund(u64),
    Withdraw(u64),
    Authorize(usize, u64),
    /// (record, amount, name a stale consent version)
    Reserve(usize, u64, bool),
    Release(usize, u64),
    /// (record, amount, name a stale consent version)
    Draw(usize, u64, bool),
    Repay(usize, u64),
    Accrue(u64),
    /// (global scope, paused)
    Pause(bool, bool),
    FeeChange(u16),
    ReserveFlag(bool),
}

fn line_op_strategy() -> impl Strategy<Value = LineOp> {
    prop_oneof![
        2 => (1u64..=1_000_000_000_000).prop_map(LineOp::Fund),
        1 => (1u64..=1_000_000_000_000).prop_map(LineOp::Withdraw),
        2 => (0usize..3, 0u64..=2_000_000_000_000).prop_map(|(r, x)| LineOp::Authorize(r, x)),
        3 => (0usize..3, 1u64..=600_000_000_000, prop::bool::weighted(0.1))
            .prop_map(|(r, x, s)| LineOp::Reserve(r, x, s)),
        1 => (0usize..3, 1u64..=600_000_000_000).prop_map(|(r, x)| LineOp::Release(r, x)),
        3 => (0usize..3, 1u64..=600_000_000_000, prop::bool::weighted(0.1))
            .prop_map(|(r, x, s)| LineOp::Draw(r, x, s)),
        2 => (0usize..3, 1u64..=700_000_000_000).prop_map(|(r, x)| LineOp::Repay(r, x)),
        2 => (0u64..=30 * 24 * 3_600).prop_map(LineOp::Accrue),
        1 => (any::<bool>(), any::<bool>()).prop_map(|(g, p)| LineOp::Pause(g, p)),
        1 => (0u16..=10_000).prop_map(LineOp::FeeChange),
        1 => prop::bool::weighted(0.8).prop_map(LineOp::ReserveFlag),
    ]
}

fn err_code(e: anchor_lang::error::Error) -> u32 {
    match e {
        anchor_lang::error::Error::AnchorError(a) => a.error_code_number,
        e => panic!("unexpected error {e:?}"),
    }
}

/// A consent version other than the record's.
fn stale_seq(rec: &BorrowRecord) -> u64 {
    rec.consent_seq ^ 1
}

/// Checks a quote's refusal `got` without depending on the quote's check
/// order: it must be the code of a gate that fails for this call, or the
/// ledger's own refusal; with no gate failing it must be the ledger's, and
/// the ledger must refuse (a quote never refuses what the ledger accepts).
fn refusal_is_explained(
    got: u32,
    gates: &[(bool, LiquidityError)],
    ledger: Result<()>,
) -> std::result::Result<(), TestCaseError> {
    let ledger = ledger.err().map(err_code);
    let failing: Vec<u32> = gates
        .iter()
        .filter(|(fails, _)| *fails)
        .map(|(_, e)| u32::from(*e))
        .collect();
    if failing.is_empty() {
        prop_assert_eq!(Some(got), ledger);
    } else {
        prop_assert!(
            failing.contains(&got) || ledger == Some(got),
            "code {} explained by neither gates {:?} nor ledger {:?}",
            got,
            failing,
            ledger
        );
    }
    Ok(())
}

/// The quote's post-state is what the ledger wrote.
fn quote_matches(q: &LineQuote, pool: &DebtPool, rec: &BorrowRecord) -> bool {
    q.record.reserved == rec.reserved
        && q.record.consumed == rec.consumed
        && q.record.released_never_drawn == rec.released_never_drawn
        && q.record.principal_outstanding == rec.principal_outstanding
        && q.record.authorized_limit == rec.authorized_limit
        && q.record.owed == pool.record_owed(rec).unwrap()
        && q.pool.cash == pool.cash
        && q.pool.total_reserved == pool.total_reserved
        && q.pool.total_principal == pool.total_principal
        && q.pool.total_consumed == pool.total_consumed
}

proptest! {
    #[test]
    fn credit_line_invariants_hold_over_random_sequences(
        base in 1u32..=MAX_RATE_BPS,
        min_borrow in 1u64..=crate::constants::MAX_MIN_BORROW,
        fee in 0u16..=10_000,
        re_reserve in any::<bool>(),
        cap_extra in proptest::option::of(0u64..=1_000_000_000_000),
        min_reserve_step in 0u64..=1_000_000_000_000,
        ops in proptest::collection::vec(line_op_strategy(), 1..100),
    ) {
        let mut cfg = config(base, 0, min_borrow);
        cfg.reserve_enabled = true;
        cfg.line_params = LineParams {
            reservation_fee_bps: fee,
            re_reserve_released: re_reserve,
            max_line_per_record: cap_extra.map_or(0, |x| min_borrow + x),
            min_reserve_step,
        };
        crate::math::validate_line_params(&cfg.line_params, min_borrow).unwrap();
        let pool_key = Pubkey::new_unique();
        let mut pool = empty_pool(Pubkey::new_unique());
        let traders = [Pubkey::new_unique(), Pubkey::new_unique(), Pubkey::new_unique()];
        // Records exist from their first authorization, checkpoints at 0.
        let mut records: Vec<BorrowRecord> = traders.iter().map(|t| new_record(pool_key, *t)).collect();
        let mut vault: u64 = 0;
        let mut now: i64 = 0;

        for op in ops {
            let (acc_before, fee_acc_before) = (pool.rate_accumulator, pool.fee_accumulator);
            match op.clone() {
                LineOp::Fund(x) => {
                    pool.accrue_line(now, &cfg).unwrap();
                    pool.record_fund(x).unwrap();
                    vault += x;
                }
                LineOp::Withdraw(x) => {
                    pool.accrue_line(now, &cfg).unwrap();
                    let before = format!("{pool:?}");
                    if pool.record_withdraw(x).is_err() {
                        prop_assert!(x > pool.cash - pool.total_reserved);
                        prop_assert_eq!(format!("{pool:?}"), before);
                        continue;
                    }
                    vault -= x;
                }
                LineOp::Authorize(r, limit) => {
                    let rec = &mut records[r];
                    let seq = rec.consent_seq + 1;
                    let before = format!("{rec:?}");
                    if DebtPool::record_authorize(rec, limit, seq, re_reserve).is_err() {
                        prop_assert!(limit < rec.used(re_reserve).unwrap());
                        prop_assert_eq!(format!("{rec:?}"), before);
                    }
                }
                LineOp::Reserve(r, x, stale) => {
                    let rec = &mut records[r];
                    let seq = if stale { stale_seq(rec) } else { rec.consent_seq };
                    let q = reserve_quote(&cfg, &pool_key, &pool, &traders[r], rec, 1, x, seq, now);
                    let q = match q {
                        Ok(q) => q,
                        Err(e) => {
                            let (mut p2, mut r2) = (pool.clone(), rec.clone());
                            p2.accrue_line(now, &cfg).unwrap();
                            let ledger = p2.record_reserve(&mut r2, x, &cfg.line_params);
                            refusal_is_explained(
                                err_code(e),
                                &[
                                    (cfg.interest_paused(), LiquidityError::Paused),
                                    (!cfg.reserve_enabled, LiquidityError::ReserveDisabled),
                                    (stale, LiquidityError::StaleConsent),
                                ],
                                ledger,
                            )?;
                            continue;
                        }
                    };
                    prop_assert!(!stale && cfg.reserve_enabled && !cfg.interest_paused());
                    pool.accrue_line(now, &cfg).unwrap();
                    pool.record_reserve(rec, x, &cfg.line_params).unwrap();
                    prop_assert!(quote_matches(&q, &pool, rec));
                }
                LineOp::Release(r, x) => {
                    let rec = &mut records[r];
                    // Release whatever is reserved when asked for more.
                    let x = x.min(rec.reserved);
                    let q = release_quote(&cfg, &pool_key, &pool, &traders[r], rec, 1, x, now);
                    let q = match q {
                        Ok(q) => q,
                        Err(e) => {
                            // No gate blocks a release: the ledger refuses alike.
                            let got = err_code(e);
                            let (mut p2, mut r2) = (pool.clone(), rec.clone());
                            p2.accrue_line(now, &cfg).unwrap();
                            let ledger = p2.record_release(&mut r2, x, re_reserve);
                            prop_assert_eq!(ledger.err().map(err_code), Some(got));
                            prop_assert_eq!(x, 0);
                            continue;
                        }
                    };
                    pool.accrue_line(now, &cfg).unwrap();
                    pool.record_release(rec, x, re_reserve).unwrap();
                    prop_assert!(quote_matches(&q, &pool, rec));
                }
                LineOp::Draw(r, x, stale) => {
                    let rec = &mut records[r];
                    // Odd amounts are folded into the reservation, so draws
                    // land often; even ones may exceed it.
                    let x = if x % 2 == 1 && rec.reserved > 0 { 1 + x % rec.reserved } else { x };
                    let seq = if stale { stale_seq(rec) } else { rec.consent_seq };
                    let q = draw_quote(
                        &cfg, &pool_key, &pool, &traders[r], rec, 1, x, seq, crate::instructions::DrawReason::SettlementLoss, &vault_info(vault), now,
                    );
                    let q = match q {
                        Ok(q) => q,
                        Err(e) => {
                            let (mut p2, mut r2) = (pool.clone(), rec.clone());
                            p2.accrue_line(now, &cfg).unwrap();
                            let ledger = p2.record_draw(&mut r2, x);
                            refusal_is_explained(
                                err_code(e),
                                &[
                                    (cfg.interest_paused(), LiquidityError::Paused),
                                    (stale, LiquidityError::StaleConsent),
                                    (
                                        x < min_borrow && x != rec.reserved,
                                        LiquidityError::BelowMinBorrow,
                                    ),
                                ],
                                ledger,
                            )?;
                            continue;
                        }
                    };
                    prop_assert!(!stale && !cfg.interest_paused());
                    pool.accrue_line(now, &cfg).unwrap();
                    pool.record_draw(rec, x).unwrap();
                    prop_assert!(quote_matches(&q, &pool, rec));
                    vault -= x;
                }
                LineOp::Repay(r, x) => {
                    let rec = &mut records[r];
                    pool.accrue_line(now, &cfg).unwrap();
                    let owed = pool.record_owed(rec).unwrap();
                    let pay = x.min(owed);
                    if pay == 0 {
                        continue;
                    }
                    let consumed = rec.consumed;
                    let o = pool.record_repay(rec, pay).unwrap();
                    prop_assert_eq!(o.fee_part + o.interest_part + o.principal_part, pay);
                    prop_assert_eq!(owed - o.debt_after, pay);
                    prop_assert_eq!(rec.consumed, consumed);
                    vault += pay;
                }
                LineOp::Accrue(dt) => {
                    now += dt as i64;
                    pool.accrue_line(now, &cfg).unwrap();
                }
                LineOp::Pause(global, paused) => {
                    // As `set_pause`: accrue at the old state, then switch.
                    pool.accrue_line(now, &cfg).unwrap();
                    if global {
                        cfg.global_paused = paused;
                    } else {
                        cfg.debt_paused = paused;
                    }
                }
                LineOp::ReserveFlag(on) => {
                    // A flag, not a rate: nothing to accrue first.
                    cfg.reserve_enabled = on;
                }
                LineOp::FeeChange(bps) => {
                    // As `set_line_params`: accrue at the old fee, then switch.
                    pool.accrue_line(now, &cfg).unwrap();
                    cfg.line_params.reservation_fee_bps = bps;
                }
            }

            // Line invariant 1
            for rec in &records {
                prop_assert!(rec.principal_outstanding <= rec.consumed);
                prop_assert!(rec.consumed <= rec.authorized_limit);
                prop_assert!(rec.used(re_reserve).unwrap() <= rec.authorized_limit);
            }
            // Line invariant 2
            let sum = |f: fn(&BorrowRecord) -> u64| records.iter().map(f).sum::<u64>();
            prop_assert_eq!(pool.total_reserved, sum(|r| r.reserved));
            prop_assert_eq!(pool.total_principal, sum(|r| r.principal_outstanding));
            prop_assert_eq!(pool.total_consumed, sum(|r| r.consumed));
            // Line invariant 3
            prop_assert!(pool.total_reserved <= pool.cash);
            prop_assert!(pool.cash <= vault);
            // Line invariant 4, rearranged so neither side subtracts.
            let lhs = pool.cash as u128 + pool.total_principal as u128 + pool.total_withdrawn as u128;
            let rhs = pool.total_funded as u128
                + pool.total_interest_repaid as u128
                + pool.total_fee_repaid as u128
                + pool.total_lender_loss as u128;
            prop_assert_eq!(lhs, rhs);
            prop_assert_eq!(pool.total_fee_accrued, pool.total_fee_repaid + sum(|r| r.fee_owed));
            prop_assert_eq!(pool.total_accrued_interest, sum(|r| r.accrued_interest));
            prop_assert_eq!(
                pool.total_interest_accrued,
                pool.total_interest_repaid + pool.total_accrued_interest
            );
            // Accumulators never fall; nothing accrues while paused.
            prop_assert!(pool.rate_accumulator >= acc_before);
            prop_assert!(pool.fee_accumulator >= fee_acc_before);
            if cfg.interest_paused() && !matches!(op, LineOp::Pause(..)) {
                prop_assert_eq!(pool.fee_accumulator, fee_acc_before);
                prop_assert_eq!(pool.rate_accumulator, acc_before);
            }
        }
    }
}
