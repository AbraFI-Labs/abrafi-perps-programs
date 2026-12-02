use super::*;
use crate::errors::LiquidityError;
use anchor_lang::Discriminator;

#[test]
fn account_sizes_are_pinned() {
    assert_eq!(DebtParams::INIT_SPACE, 26);
    assert_eq!(LineParams::INIT_SPACE, 19);
    // The line fields came out of the config's reserved tail (127 -> 106);
    // the auction allow-list and fallback-buyer fields (1 + 32 + 4 bytes)
    // went back into it, so the size has not changed.
    assert_eq!(LiquidityConfig::LEN, 524);
    // The SDK reads `auctions_resumed_ts` at this offset: the last field
    // before the 94 reserved bytes.
    assert_eq!(LiquidityConfig::LEN - 94 - 8, 422);
    // 64 bytes of line fields did not fit the 63-byte tail: the pool grew by
    // 64 and kept its 63-byte tail.
    assert_eq!(DebtPool::LEN, 331);
    // 8 + 178 + 128: the old 32-byte tail became the line fields plus a new
    // 32-byte tail.
    assert_eq!(BorrowRecord::LEN, 314);
    // 8 + 2 + 32 + 1 + 2 + 4 + 1 + 2 + 32 + 8 + 1 + 31: the token program,
    // lot counter and mint decimals came out of the 64-byte tail, and the
    // 8-byte minimum fill went back into it.
    assert_eq!(AuctionMarket::LEN, 124);
    // 8 + 2 + 64 + 8 + 1 + 32 + 8 + (2 + 4 + 2) + 6 * 8 + 4 + 32 + 1 + 31:
    // the mint decimals came out of the 32-byte tail.
    assert_eq!(CollateralLot::LEN, 247);
}

#[test]
fn serialized_size_equals_len() {
    // Borsh writes fixed-size fields only, so a default value serialises to
    // exactly the allocated size minus the discriminator.
    let config = config();
    let mut buf = Vec::new();
    config.try_serialize(&mut buf).unwrap();
    assert_eq!(buf.len(), LiquidityConfig::LEN);
    assert_eq!(&buf[..8], LiquidityConfig::DISCRIMINATOR);
}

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
        auction_enabled: true,
        liquidation_use_enabled: false,
        debt_params: DebtParams {
            base_rate_bps: 500,
            slope_bps: 2_000,
            kink_utilisation_bps: 5_000,
            min_borrow: 1,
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

/// The program error code of a refused gate.
fn err(r: Result<()>) -> u32 {
    match r.unwrap_err() {
        Error::AnchorError(e) => e.error_code_number,
        e => panic!("unexpected error {e:?}"),
    }
}

fn code(e: LiquidityError) -> u32 {
    u32::from(e)
}

#[test]
fn open_config_passes_every_gate() {
    let c = config();
    c.require_not_globally_paused().unwrap();
    c.require_debt_open().unwrap();
    c.require_borrow_open().unwrap();
    c.require_auction_open().unwrap();
}

#[test]
fn global_pause_refuses_every_money_path() {
    let mut c = config();
    c.global_paused = true;
    assert_eq!(
        err(c.require_not_globally_paused()),
        code(LiquidityError::Paused)
    );
    assert_eq!(err(c.require_debt_open()), code(LiquidityError::Paused));
    assert_eq!(err(c.require_borrow_open()), code(LiquidityError::Paused));
    assert_eq!(err(c.require_auction_open()), code(LiquidityError::Paused));
}

#[test]
fn debt_pause_refuses_debt_paths_only() {
    let mut c = config();
    c.debt_paused = true;
    assert_eq!(err(c.require_debt_open()), code(LiquidityError::Paused));
    assert_eq!(err(c.require_borrow_open()), code(LiquidityError::Paused));
    c.require_auction_open().unwrap();
}

#[test]
fn auction_pause_refuses_auctions_only() {
    let mut c = config();
    c.auction_paused = true;
    assert_eq!(
        err(c.require_auction_open()),
        code(LiquidityError::AuctionPaused)
    );
    c.require_borrow_open().unwrap();
}

#[test]
fn feature_flags_refuse_their_paths() {
    let mut c = config();
    c.borrow_enabled = false;
    assert_eq!(
        err(c.require_borrow_open()),
        code(LiquidityError::BorrowDisabled)
    );
    c.require_debt_open().unwrap();
    c.auction_enabled = false;
    assert_eq!(
        err(c.require_auction_open()),
        code(LiquidityError::AuctionDisabled)
    );
}

#[test]
fn unconfigured_rate_refuses_borrow() {
    let mut c = config();
    c.debt_params.base_rate_bps = 0;
    assert_eq!(
        err(c.require_borrow_open()),
        code(LiquidityError::InvalidRateParams)
    );
}

#[test]
fn liquidation_use_is_on_hold_by_default() {
    let mut c = config();
    assert_eq!(
        err(c.require_liquidation_use()),
        code(LiquidityError::OnHold)
    );
    c.liquidation_use_enabled = true;
    c.require_liquidation_use().unwrap();
}

#[test]
fn role_keys_are_separate_and_non_default() {
    let c = config();
    for role in Role::ALL {
        assert_eq!(
            err(c.require_role_key_allowed(role, Pubkey::default())),
            code(LiquidityError::InvalidAuthority)
        );
        c.require_role_key_allowed(role, Pubkey::new_unique())
            .unwrap();
        // Re-proposing the same key for the same role is allowed by this
        // check; another role's key is not.
        c.require_role_key_allowed(role, c.role_key(role)).unwrap();
        for other in Role::ALL {
            if other != role {
                assert_eq!(
                    err(c.require_role_key_allowed(role, c.role_key(other))),
                    code(LiquidityError::InvalidAuthority)
                );
            }
        }
    }
}

#[test]
fn role_accessors_touch_only_their_role() {
    let mut c = config();
    for role in Role::ALL {
        let key = Pubkey::new_unique();
        c.set_pending_role_key(role, key);
        assert_eq!(c.pending_role_key(role), key);
        c.set_role_key(role, key);
        assert_eq!(c.role_key(role), key);
        for other in Role::ALL {
            if other != role {
                assert_ne!(c.role_key(other), key);
                assert_ne!(c.pending_role_key(other), key);
            }
        }
    }
}

fn pool(principal: u64, last: i64) -> DebtPool {
    DebtPool {
        version: 1,
        bump: 255,
        authority_bump: 255,
        config: Pubkey::new_unique(),
        mint: Pubkey::new_unique(),
        vault: Pubkey::new_unique(),
        cash: 1_000_000,
        total_principal: principal,
        total_accrued_interest: 0,
        rate_accumulator: 0,
        last_accrual_ts: last,
        total_borrowed: 0,
        total_repaid_principal: 0,
        total_interest_repaid: 0,
        total_funded: 0,
        total_withdrawn: 0,
        total_interest_accrued: 0,
        pull_authority_bump: 0,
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

fn record(principal: u64) -> BorrowRecord {
    BorrowRecord {
        version: 1,
        pool: Pubkey::new_unique(),
        trader_account: Pubkey::new_unique(),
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

/// A flat curve at `bps` a year, whatever the utilisation.
fn flat(bps: u32) -> DebtParams {
    DebtParams {
        base_rate_bps: bps,
        slope_bps: 0,
        kink_utilisation_bps: 5_000,
        min_borrow: 1,
        max_debt_per_record: 0,
    }
}

const YEAR: i64 = crate::constants::SECONDS_PER_YEAR as i64;

/// The pool's totals equal the sums over its records, and lifetime interest
/// is what was paid plus what is still accrued.
fn assert_reconciles(p: &DebtPool, records: &[&BorrowRecord]) {
    let principal: u64 = records.iter().map(|r| r.principal_outstanding).sum();
    let accrued: u64 = records.iter().map(|r| r.accrued_interest).sum();
    assert_eq!(p.total_principal, principal);
    assert_eq!(p.total_accrued_interest, accrued);
    assert_eq!(
        p.total_interest_accrued,
        p.total_interest_repaid + p.total_accrued_interest
    );
    assert_eq!(
        p.total_borrowed,
        p.total_repaid_principal + p.total_principal
    );
}

/// Borrow `amount` on `r` at `now` (accrues the pool first, as the handler).
fn borrow(p: &mut DebtPool, r: &mut BorrowRecord, amount: u64, now: i64, params: &DebtParams) {
    p.accrue(now, params, false).unwrap();
    p.record_borrow(r, amount).unwrap();
}

fn repay(
    p: &mut DebtPool,
    r: &mut BorrowRecord,
    pay: u64,
    now: i64,
    params: &DebtParams,
) -> RepayOutcome {
    p.accrue(now, params, false).unwrap();
    p.record_repay(r, pay).unwrap()
}

#[test]
fn zero_elapsed_owes_no_interest() {
    let params = flat(1_000);
    let mut p = pool(0, 1_000);
    let mut r = record(0);
    borrow(&mut p, &mut r, 1_000_000, 1_000, &params);
    assert_eq!(p.record_debt(&r).unwrap(), 1_000_000);
    p.accrue(1_000, &params, false).unwrap();
    assert_eq!(p.record_debt(&r).unwrap(), 1_000_000);
    assert_eq!(p.rate_accumulator, 0);
}

#[test]
fn one_second_rounds_up_to_one_atom_and_keeps_the_remainder() {
    let params = flat(1_000);
    let mut p = pool(0, 0);
    let mut r = record(0);
    borrow(&mut p, &mut r, 1_000_000, 0, &params);
    p.accrue(1, &params, false).unwrap();
    // 1e6 * 1000 * 1 / 3.1536e11 = 0.0032 atoms: owed as one atom (rounded up).
    assert_eq!(p.record_debt(&r).unwrap(), 1_000_001);
    p.accrue_record(&mut r).unwrap();
    assert_eq!(
        (r.accrued_interest, r.interest_remainder),
        (0, 1_000_000_000)
    );
    assert_eq!(r.last_accrual_ts, 1);
    assert_eq!(p.record_debt(&r).unwrap(), 1_000_001);
}

#[test]
fn a_year_at_10_percent_is_exactly_10_percent() {
    let params = flat(1_000);
    let mut p = pool(0, 0);
    let mut r = record(0);
    borrow(&mut p, &mut r, 1_000_000, 0, &params);
    p.accrue(YEAR, &params, false).unwrap();
    assert_eq!(p.record_debt(&r).unwrap(), 1_100_000);
    // Accruing every day instead gives the same total: simple, and exact.
    let mut q = pool(0, 0);
    let mut s = record(0);
    borrow(&mut q, &mut s, 1_000_000, 0, &params);
    for day in 1..=365 {
        q.accrue(day * 86_400, &params, false).unwrap();
        q.accrue_record(&mut s).unwrap();
    }
    assert_eq!((s.accrued_interest, s.interest_remainder), (100_000, 0));
    assert_eq!(q.record_debt(&s).unwrap(), 1_100_000);
    assert_reconciles(&q, &[&s]);
}

#[test]
fn interest_never_compounds() {
    // Two years at 10% on 1,000,000 is 200,000 even after the first year's
    // interest is accrued into the record.
    let params = flat(1_000);
    let mut p = pool(0, 0);
    let mut r = record(0);
    borrow(&mut p, &mut r, 1_000_000, 0, &params);
    p.accrue(YEAR, &params, false).unwrap();
    p.accrue_record(&mut r).unwrap();
    p.accrue(2 * YEAR, &params, false).unwrap();
    assert_eq!(p.record_debt(&r).unwrap(), 1_200_000);
}

#[test]
fn same_time_double_accrue_is_a_no_op() {
    let params = flat(1_000);
    let mut p = pool(0, 0);
    let mut r = record(0);
    borrow(&mut p, &mut r, 1_000_000, 0, &params);
    p.accrue(86_400, &params, false).unwrap();
    p.accrue_record(&mut r).unwrap();
    let (pool_before, record_before) = (format!("{p:?}"), format!("{r:?}"));
    p.accrue(86_400, &params, false).unwrap();
    p.accrue_record(&mut r).unwrap();
    assert_eq!(
        (format!("{p:?}"), format!("{r:?}")),
        (pool_before, record_before)
    );
}

#[test]
fn a_five_year_gap_at_the_cap_does_not_overflow() {
    let params = flat(crate::constants::MAX_RATE_BPS);
    let mut p = pool(0, 0);
    p.cash = u64::MAX;
    let mut r = record(0);
    let big = u64::MAX / 8;
    borrow(&mut p, &mut r, big, 0, &params);
    p.accrue(5 * YEAR, &params, false).unwrap();
    // 100% a year for five years: principal + 5 x principal.
    assert_eq!(p.record_debt(&r).unwrap(), big + 5 * big);
    p.accrue_record(&mut r).unwrap();
    assert_eq!(r.accrued_interest, 5 * big);
    assert_reconciles(&p, &[&r]);
    // Past u64, the debt fails closed instead of wrapping.
    p.accrue(9 * YEAR, &params, false).unwrap();
    assert_eq!(
        err(p.record_debt(&r).map(|_| ())),
        code(LiquidityError::MathOverflow)
    );
}

#[test]
fn a_rate_change_applies_only_from_the_change() {
    // Half a year at 10%, then the admin sets 20% (accruing first at the old
    // rate, as `set_debt_params` does), then half a year at 20%: 5% + 10%.
    let (old, new) = (flat(1_000), flat(2_000));
    let mut p = pool(0, 0);
    let mut r = record(0);
    borrow(&mut p, &mut r, 1_000_000, 0, &old);
    p.accrue(YEAR / 2, &old, false).unwrap();
    p.accrue(YEAR, &new, false).unwrap();
    assert_eq!(p.record_debt(&r).unwrap(), 1_150_000);
}

#[test]
fn a_later_borrow_earns_interest_only_from_its_draw() {
    let params = flat(1_000);
    let mut p = pool(0, 0);
    p.cash = 10_000_000;
    let mut r = record(0);
    borrow(&mut p, &mut r, 1_000_000, 0, &params);
    borrow(&mut p, &mut r, 1_000_000, YEAR / 2, &params);
    p.accrue(YEAR, &params, false).unwrap();
    // 10% on 1,000,000 for a year + 10% on 1,000,000 for half a year.
    assert_eq!(p.record_debt(&r).unwrap(), 2_000_000 + 100_000 + 50_000);
    // A record opened at the pool's current accumulator owes nothing for the
    // time before it.
    let mut late = record(0);
    late.accumulator_checkpoint = p.rate_accumulator;
    p.record_borrow(&mut late, 10).unwrap();
    assert_eq!(p.record_debt(&late).unwrap(), 10);
}

#[test]
fn interest_is_paused_by_the_global_or_debt_pause_only() {
    let mut c = config();
    assert!(!c.interest_paused());
    c.auction_paused = true;
    assert!(
        !c.interest_paused(),
        "the auction pause does not touch debt"
    );
    c.debt_paused = true;
    assert!(c.interest_paused());
    c.debt_paused = false;
    c.global_paused = true;
    assert!(c.interest_paused());
}

#[test]
fn no_interest_runs_while_the_debt_pool_is_paused() {
    // A quarter running, a half paused, a quarter running at 10%: 5%, not 10%.
    let params = flat(1_000);
    let mut p = pool(0, 0);
    let mut r = record(0);
    borrow(&mut p, &mut r, 1_000_000, 0, &params);
    // The pause accrues first at the running state.
    p.accrue(YEAR / 4, &params, false).unwrap();
    let at_pause = p.record_debt(&r).unwrap();
    assert_eq!(at_pause, 1_025_000);
    // Any accrual while paused (a repayment, `accrue_interest`, a read)
    // charges nothing and only moves the checkpoint.
    let a = p.accrue(YEAR / 2, &params, true).unwrap();
    assert_eq!(
        (a.rate_bps, a.dt, a.accumulator_after, p.last_accrual_ts),
        (0, (YEAR / 4) as u64, a.accumulator_before, YEAR / 2)
    );
    assert_eq!(p.record_debt(&r).unwrap(), at_pause);
    // A read quoted during the pause sees the debt at the pause time.
    let q = p.quote_accrual(YEAR / 2 + 1_000, &params, true).unwrap();
    assert_eq!(
        DebtPool::record_debt_at(&r, q.accumulator_after).unwrap(),
        at_pause
    );
    // Unpause accrues the paused span at 0, so it is skipped for everyone.
    p.accrue(3 * YEAR / 4, &params, true).unwrap();
    assert_eq!(p.record_debt(&r).unwrap(), at_pause);
    p.accrue(YEAR, &params, false).unwrap();
    assert_eq!(p.record_debt(&r).unwrap(), 1_050_000);
    p.accrue_record(&mut r).unwrap();
    assert_eq!(r.accrued_interest, 50_000);
    assert_reconciles(&p, &[&r]);
}

#[test]
fn pause_and_unpause_in_the_same_second_change_nothing() {
    let params = flat(1_000);
    let mut p = pool(0, 0);
    let mut r = record(0);
    borrow(&mut p, &mut r, 1_000_000, 0, &params);
    p.accrue(YEAR / 2, &params, false).unwrap();
    let before = format!("{p:?}");
    // Pause, then unpause at the same second: each accrues 0 seconds.
    p.accrue(YEAR / 2, &params, false).unwrap();
    p.accrue(YEAR / 2, &params, true).unwrap();
    assert_eq!(format!("{p:?}"), before);
    p.accrue(YEAR, &params, false).unwrap();
    assert_eq!(p.record_debt(&r).unwrap(), 1_100_000);
}

#[test]
fn a_rate_change_while_paused_applies_only_after_the_unpause() {
    // Half a year at 10%, pause, the admin sets 20% while paused (accruing
    // first at 0), unpause a quarter later, a quarter at 20%: 5% + 5%.
    let (old, new) = (flat(1_000), flat(2_000));
    let mut p = pool(0, 0);
    let mut r = record(0);
    borrow(&mut p, &mut r, 1_000_000, 0, &old);
    p.accrue(YEAR / 2, &old, false).unwrap();
    p.accrue(5 * YEAR / 8, &old, true).unwrap();
    p.accrue(3 * YEAR / 4, &new, true).unwrap();
    assert_eq!(p.record_debt(&r).unwrap(), 1_050_000);
    p.accrue(YEAR, &new, false).unwrap();
    assert_eq!(p.record_debt(&r).unwrap(), 1_100_000);
}

#[test]
fn a_repayment_while_paused_pays_interest_to_the_pause_time() {
    let params = flat(1_000);
    let mut p = pool(0, 0);
    p.cash = 10_000_000;
    let (mut r, mut s) = (record(0), record(0));
    borrow(&mut p, &mut r, 1_000_000, 0, &params);
    borrow(&mut p, &mut s, 2_000_000, 0, &params);
    p.accrue(YEAR / 2, &params, false).unwrap();
    // Paused a year later, `r` repays in full: principal + 5%.
    p.accrue(3 * YEAR / 2, &params, true).unwrap();
    let debt = p.record_debt(&r).unwrap();
    assert_eq!(debt, 1_050_000);
    let out = p.record_repay(&mut r, debt).unwrap();
    assert_eq!(
        (out.interest_part, out.principal_part, out.closed),
        (50_000, 1_000_000, true)
    );
    // The other borrower owes interest to the pause time only, and the
    // totals still reconcile.
    p.accrue_record(&mut s).unwrap();
    assert_eq!(s.accrued_interest, 100_000);
    assert_reconciles(&p, &[&r, &s]);
}

#[test]
fn pool_accrue_with_a_backwards_clock_changes_nothing() {
    let params = flat(1_000);
    let mut p = pool(1_000_000, 1_000);
    let before = format!("{p:?}");
    p.accrue(999, &params, false).unwrap();
    assert_eq!(format!("{p:?}"), before);
}

#[test]
fn pool_accrue_without_principal_only_moves_the_timestamp() {
    // No rate is read while nothing is lent, so an unset curve does not block it.
    let mut p = pool(0, 1_000);
    let a = p.accrue(5_000, &DebtParams::default(), false).unwrap();
    assert_eq!(
        (a.rate_bps, p.rate_accumulator, p.last_accrual_ts),
        (0, 0, 5_000)
    );
}

#[test]
fn the_rate_follows_utilisation_of_drawn_principal() {
    let params = config().debt_params; // 5% to the 50% kink, +20% to 100%
    let mut p = pool(1_000_000, 0);
    p.cash = 1_000_000;
    let a = p.accrue(10, &params, false).unwrap();
    assert_eq!(
        (a.utilisation_bps, a.rate_bps, p.rate_accumulator),
        (5_000, 500, 5_000)
    );
    p.cash = 0;
    let a = p.accrue(11, &params, false).unwrap();
    assert_eq!(
        (a.utilisation_bps, a.rate_bps, p.rate_accumulator),
        (10_000, 2_500, 7_500)
    );
}

#[test]
fn fund_and_withdraw_book_exactly() {
    let mut p = pool(0, 0);
    p.record_fund(500).unwrap();
    assert_eq!((p.cash, p.total_funded), (1_000_500, 500));
    assert_eq!(err(p.record_fund(0)), code(LiquidityError::ZeroAmount));
    assert_eq!(
        err(p.record_withdraw(1_000_501)),
        code(LiquidityError::InsufficientPoolCash)
    );
    assert_eq!(err(p.record_withdraw(0)), code(LiquidityError::ZeroAmount));
    p.record_withdraw(1_000_500).unwrap();
    assert_eq!((p.cash, p.total_withdrawn), (0, 1_000_500));
    p.require_vault_covers_cash(0).unwrap();
    p.cash = 1;
    assert_eq!(
        err(p.require_vault_covers_cash(0)),
        code(LiquidityError::PoolVaultShort)
    );
}

#[test]
fn repay_pays_interest_first_then_principal_and_closes() {
    let params = flat(1_000);
    let mut p = pool(0, 0);
    let mut r = record(0);
    borrow(&mut p, &mut r, 1_000_000, 0, &params);
    assert_eq!(
        (p.cash, p.total_principal, p.total_borrowed),
        (0, 1_000_000, 1_000_000)
    );
    // A year later: 100,000 interest. 40,000 pays interest only.
    let o = repay(&mut p, &mut r, 40_000, YEAR, &params);
    assert_eq!(
        (o.interest_part, o.principal_part, o.closed, o.debt_after),
        (40_000, 0, false, 1_060_000)
    );
    assert_eq!(
        (r.accrued_interest, r.principal_outstanding),
        (60_000, 1_000_000)
    );
    assert_reconciles(&p, &[&r]);
    // 70,000 pays the remaining 60,000 interest, then 10,000 principal.
    let o = repay(&mut p, &mut r, 70_000, YEAR, &params);
    assert_eq!(
        (o.interest_part, o.principal_part, o.debt_after),
        (60_000, 10_000, 990_000)
    );
    assert_reconciles(&p, &[&r]);
    let o = repay(&mut p, &mut r, 990_000, YEAR, &params);
    assert!(o.closed);
    assert_eq!(
        (
            o.debt_after,
            r.principal_outstanding,
            p.total_principal,
            p.total_accrued_interest
        ),
        (0, 0, 0, 0)
    );
    assert_eq!(
        (p.total_repaid_principal, p.total_interest_repaid),
        (1_000_000, 100_000)
    );
    assert_eq!(p.cash, 1_100_000);
    assert_reconciles(&p, &[&r]);
}

#[test]
fn paying_all_interest_collects_the_rounding_atom() {
    let params = flat(1_000);
    let mut p = pool(0, 0);
    let mut r = record(0);
    borrow(&mut p, &mut r, 1_000_000, 0, &params);
    // One second: owes 1 atom of interest (0.0032 rounded up).
    let o = repay(&mut p, &mut r, 1, 1, &params);
    assert_eq!(
        (o.interest_part, o.principal_part, o.debt_after),
        (1, 0, 1_000_000)
    );
    assert_eq!((r.accrued_interest, r.interest_remainder), (0, 0));
    assert_eq!((p.total_interest_accrued, p.total_interest_repaid), (1, 1));
    assert_reconciles(&p, &[&r]);
}

#[test]
fn repay_refuses_zero_and_overpayment() {
    let params = flat(1_000);
    let mut p = pool(0, 0);
    let mut r = record(0);
    borrow(&mut p, &mut r, 100, 0, &params);
    assert_eq!(
        err(p.record_repay(&mut r, 0).map(|_| ())),
        code(LiquidityError::NothingToRepay)
    );
    assert_eq!(
        err(p.record_repay(&mut r, 101).map(|_| ())),
        code(LiquidityError::AccountingInvariant)
    );
}

#[test]
fn pool_totals_reconcile_after_mixed_borrows_and_repays() {
    let params = config().debt_params;
    let mut p = pool(0, 0);
    p.cash = 10_000_000;
    let (mut a, mut b) = (record(0), record(0));
    borrow(&mut p, &mut a, 3_000_000, 0, &params);
    borrow(&mut p, &mut b, 4_000_000, 1_000, &params);
    repay(&mut p, &mut a, 12_345, 90_000, &params);
    borrow(&mut p, &mut a, 500_000, 200_000, &params);
    repay(&mut p, &mut b, 1_000_001, 3_000_000, &params);
    p.accrue(YEAR, &params, false).unwrap();
    p.accrue_record(&mut a).unwrap();
    assert_reconciles(&p, &[&a, &b]);
    let debt_b = p.record_debt(&b).unwrap();
    let o = repay(&mut p, &mut b, debt_b, YEAR, &params);
    assert!(o.closed);
    assert_reconciles(&p, &[&a, &b]);
    // Every atom is accounted for: cash = funded - lent + repaid.
    assert_eq!(
        p.cash,
        10_000_000 - p.total_borrowed + p.total_repaid_principal + p.total_interest_repaid
    );
}

#[test]
fn apply_accrual_refuses_a_quote_for_other_state() {
    let params = flat(1_000);
    let mut p = pool(1_000_000, 0);
    let a = p.quote_accrual(86_400, &params, false).unwrap();
    p.rate_accumulator += 1;
    assert_eq!(
        err(p.apply_accrual(&a)),
        code(LiquidityError::AccountingInvariant)
    );
}

#[test]
fn a_record_ahead_of_the_pool_is_refused() {
    let p = pool(1_000_000, 0);
    let mut r = record(1_000_000);
    r.accumulator_checkpoint = 1;
    assert_eq!(
        err(p.record_debt(&r).map(|_| ())),
        code(LiquidityError::AccountingInvariant)
    );
}

#[test]
fn auto_repay_gate_is_off_by_default() {
    let mut c = config();
    assert_eq!(
        err(c.require_auto_repay()),
        code(LiquidityError::AutoRepayDisabled)
    );
    c.auto_repay_enabled = true;
    c.require_auto_repay().unwrap();
}

// ------------------------------------------------------------ credit line

/// Little-endian bytes of `buf` at `off..off + N`.
fn at<const N: usize>(buf: &[u8], off: usize) -> [u8; N] {
    buf[off..off + N].try_into().unwrap()
}

#[test]
fn line_field_offsets_are_pinned() {
    // Offsets include the 8-byte discriminator.
    let mut c = config();
    c.auto_repay_enabled = true;
    c.reserve_enabled = true;
    c.settle_reassess_enabled = true;
    c.line_params = LineParams {
        reservation_fee_bps: 0x0102,
        re_reserve_released: true,
        max_line_per_record: 0x1111_2222_3333_4444,
        min_reserve_step: 0x5555_6666_7777_8888,
    };
    let mut buf = Vec::new();
    c.try_serialize(&mut buf).unwrap();
    assert_eq!(buf[396], 1, "auto_repay_enabled");
    assert_eq!(buf[397], 1, "reserve_enabled");
    assert_eq!(buf[398], 1, "settle_reassess_enabled");
    assert_eq!(u16::from_le_bytes(at(&buf, 399)), 0x0102);
    assert_eq!(buf[401], 1, "re_reserve_released");
    assert_eq!(u64::from_le_bytes(at(&buf, 402)), 0x1111_2222_3333_4444);
    assert_eq!(u64::from_le_bytes(at(&buf, 410)), 0x5555_6666_7777_8888);
    assert_eq!(&buf[418..422], &[0u8; 4], "both sale fees 0");
    assert_eq!(&buf[422..430], &[0u8; 8], "auctions_resumed_ts 0");
    assert_eq!(&buf[430..], &[0u8; 94]);

    let mut p = pool(0, 0);
    p.pull_authority_bump = 0xAB;
    p.total_reserved = 1;
    p.total_consumed = 2;
    p.fee_accumulator = 3;
    p.fee_last_ts = 4;
    p.total_fee_accrued = 5;
    p.total_fee_repaid = 6;
    p.total_lender_loss = 7;
    let mut buf = Vec::new();
    p.try_serialize(&mut buf).unwrap();
    assert_eq!(buf.len(), DebtPool::LEN);
    assert_eq!(buf[203], 0xAB, "pull_authority_bump");
    assert_eq!(u64::from_le_bytes(at(&buf, 204)), 1);
    assert_eq!(u64::from_le_bytes(at(&buf, 212)), 2);
    assert_eq!(u128::from_le_bytes(at(&buf, 220)), 3);
    assert_eq!(i64::from_le_bytes(at(&buf, 236)), 4);
    assert_eq!(u64::from_le_bytes(at(&buf, 244)), 5);
    assert_eq!(u64::from_le_bytes(at(&buf, 252)), 6);
    assert_eq!(u64::from_le_bytes(at(&buf, 260)), 7);
    assert_eq!(&buf[268..276], &[0u8; 8], "total_auction_fees");
    assert_eq!(&buf[276..], &[0u8; 55]);

    let mut r = record(0);
    r.bump = 0xCD;
    r.authorized_limit = 11;
    r.consent_seq = 12;
    r.reserved = 13;
    r.consumed = 14;
    r.released_never_drawn = 15;
    r.fee_owed = 16;
    r.fee_remainder = 17;
    r.fee_checkpoint = 18;
    r.total_fee_paid = 19;
    r.lender_loss_recorded = 20;
    let mut buf = Vec::new();
    r.try_serialize(&mut buf).unwrap();
    assert_eq!(buf.len(), BorrowRecord::LEN);
    assert_eq!(buf[185], 0xCD, "bump");
    assert_eq!(u64::from_le_bytes(at(&buf, 186)), 11);
    assert_eq!(u64::from_le_bytes(at(&buf, 194)), 12);
    assert_eq!(u64::from_le_bytes(at(&buf, 202)), 13);
    assert_eq!(u64::from_le_bytes(at(&buf, 210)), 14);
    assert_eq!(u64::from_le_bytes(at(&buf, 218)), 15);
    assert_eq!(u64::from_le_bytes(at(&buf, 226)), 16);
    assert_eq!(u128::from_le_bytes(at(&buf, 234)), 17);
    assert_eq!(u128::from_le_bytes(at(&buf, 250)), 18);
    assert_eq!(u64::from_le_bytes(at(&buf, 266)), 19);
    assert_eq!(u64::from_le_bytes(at(&buf, 274)), 20);
    assert_eq!(&buf[282..], &[0u8; 32]);
}

#[test]
fn reserve_gate_needs_the_flag_and_an_open_debt_path() {
    let mut c = config();
    assert!(!c.reserve_enabled);
    assert_eq!(
        err(c.require_reserve_open()),
        code(LiquidityError::ReserveDisabled)
    );
    c.reserve_enabled = true;
    c.require_reserve_open().unwrap();
    // A reservation needs every draw gate: the borrow flag and a rate.
    c.borrow_enabled = false;
    assert_eq!(
        err(c.require_reserve_open()),
        code(LiquidityError::BorrowDisabled)
    );
    c.borrow_enabled = true;
    let rate = c.debt_params.base_rate_bps;
    c.debt_params.base_rate_bps = 0;
    assert_eq!(
        err(c.require_reserve_open()),
        code(LiquidityError::InvalidRateParams)
    );
    c.debt_params.base_rate_bps = rate;
    c.require_reserve_open().unwrap();
    c.auction_paused = true;
    c.require_reserve_open().unwrap();
    c.debt_paused = true;
    assert_eq!(err(c.require_reserve_open()), code(LiquidityError::Paused));
    c.debt_paused = false;
    c.global_paused = true;
    assert_eq!(err(c.require_reserve_open()), code(LiquidityError::Paused));
}

/// A line config: reservations on, `fee_bps` a year, 10% interest.
fn line_config(fee_bps: u16, re_reserve: bool) -> LiquidityConfig {
    let mut c = config();
    c.reserve_enabled = true;
    c.debt_params = flat(1_000);
    c.line_params = LineParams {
        reservation_fee_bps: fee_bps,
        re_reserve_released: re_reserve,
        max_line_per_record: 0,
        min_reserve_step: 0,
    };
    c
}

/// A pool holding `cash`, accrued at time 0.
fn line_pool(cash: u64) -> DebtPool {
    let mut p = pool(0, 0);
    p.cash = cash;
    p.total_funded = cash;
    p
}

/// A record authorized up to `limit` under consent 1.
fn line_record(limit: u64) -> BorrowRecord {
    let mut r = record(0);
    r.total_borrowed = 0;
    DebtPool::record_authorize(&mut r, limit, 1, false).unwrap();
    r
}

fn err_of<T: std::fmt::Debug>(r: Result<T>) -> u32 {
    match r.unwrap_err() {
        Error::AnchorError(e) => e.error_code_number,
        e => panic!("unexpected error {e:?}"),
    }
}

#[test]
fn authorization_needs_a_newer_consent_and_covers_what_is_used() {
    let mut r = record(0);
    DebtPool::record_authorize(&mut r, 1_000, 1, false).unwrap();
    assert_eq!((r.authorized_limit, r.consent_seq), (1_000, 1));
    // Same or older consent: refused, nothing written.
    for seq in [0, 1] {
        assert_eq!(
            err_of(DebtPool::record_authorize(&mut r, 2_000, seq, false)),
            code(LiquidityError::StaleConsent)
        );
    }
    assert_eq!((r.authorized_limit, r.consent_seq), (1_000, 1));
    // The limit may not fall below consumed + reserved (+ released while
    // re-reservation is off).
    r.consumed = 300;
    r.reserved = 200;
    r.released_never_drawn = 100;
    assert_eq!(
        err_of(DebtPool::record_authorize(&mut r, 599, 2, false)),
        code(LiquidityError::AuthorizationBelowUsed)
    );
    assert_eq!((r.authorized_limit, r.consent_seq), (1_000, 1));
    DebtPool::record_authorize(&mut r, 600, 2, false).unwrap();
    // With re-reservation on, released capacity no longer counts.
    DebtPool::record_authorize(&mut r, 500, 3, true).unwrap();
    assert_eq!(
        err_of(DebtPool::record_authorize(&mut r, 499, 4, true)),
        code(LiquidityError::AuthorizationBelowUsed)
    );
    assert_eq!((r.authorized_limit, r.consent_seq), (500, 3));
}

#[test]
fn a_record_lent_outside_a_line_cannot_be_authorized() {
    // An old `borrow` record: principal with no consumed capacity.
    let mut r = record(500);
    let before = format!("{r:?}");
    assert_eq!(
        err_of(DebtPool::record_authorize(&mut r, 10_000, 1, false)),
        code(LiquidityError::AccountingInvariant)
    );
    assert_eq!(format!("{r:?}"), before);
    // P == C (every principal atom was a draw) is a line record.
    r.consumed = 500;
    DebtPool::record_authorize(&mut r, 10_000, 1, false).unwrap();
    assert_eq!((r.authorized_limit, r.consent_seq), (10_000, 1));
}

#[test]
fn reserve_respects_the_limit_the_cap_and_the_pool() {
    let c = line_config(0, false);
    let mut p = line_pool(1_000);
    let mut r = line_record(700);
    p.record_reserve(&mut r, 400, &c.line_params).unwrap();
    assert_eq!((r.reserved, p.total_reserved, p.cash), (400, 400, 1_000));
    // Over the authorized limit.
    let before = (format!("{p:?}"), format!("{r:?}"));
    assert_eq!(
        err_of(p.record_reserve(&mut r, 301, &c.line_params)),
        code(LiquidityError::AuthorizationExceeded)
    );
    assert_eq!(
        err_of(p.record_reserve(&mut r, 0, &c.line_params)),
        code(LiquidityError::ZeroAmount)
    );
    // Over the per-record cap on reserved + consumed.
    let mut capped = c.line_params;
    capped.max_line_per_record = 450;
    assert_eq!(
        err_of(p.record_reserve(&mut r, 51, &capped)),
        code(LiquidityError::DebtLimitExceeded)
    );
    assert_eq!((format!("{p:?}"), format!("{r:?}")), before);
    p.record_reserve(&mut r, 50, &capped).unwrap();
    // A second record cannot reserve cash already promised to the first.
    let mut other = line_record(1_000);
    other.trader_account = Pubkey::new_unique();
    assert_eq!(
        err_of(p.record_reserve(&mut other, 551, &c.line_params)),
        code(LiquidityError::PoolCapacityExceeded)
    );
    p.record_reserve(&mut other, 550, &c.line_params).unwrap();
    assert_eq!(p.total_reserved, p.cash);
    assert_eq!(p.free_cash().unwrap(), 0);
}

#[test]
fn release_frees_cash_and_keeps_released_capacity_while_re_reserve_is_off() {
    let c = line_config(0, false);
    let mut p = line_pool(1_000);
    let mut r = line_record(600);
    p.record_reserve(&mut r, 600, &c.line_params).unwrap();
    assert_eq!(
        err_of(p.record_release(&mut r, 601, false)),
        code(LiquidityError::ReservationExceeded)
    );
    assert_eq!(
        err_of(p.record_release(&mut r, 0, false)),
        code(LiquidityError::ZeroAmount)
    );
    p.record_release(&mut r, 200, false).unwrap();
    assert_eq!(
        (r.reserved, r.released_never_drawn, p.total_reserved),
        (400, 200, 400)
    );
    // Released capacity still counts against the limit: no room left.
    assert_eq!(
        err_of(p.record_reserve(&mut r, 1, &c.line_params)),
        code(LiquidityError::AuthorizationExceeded)
    );
    // With re-reservation on, a release is not tracked and its room returns.
    let c = line_config(0, true);
    p.record_release(&mut r, 100, true).unwrap();
    assert_eq!((r.reserved, r.released_never_drawn), (300, 200));
    p.record_reserve(&mut r, 300, &c.line_params).unwrap();
    assert_eq!(r.reserved, 600);
}

#[test]
fn draw_moves_reservation_to_principal_and_consumed() {
    let c = line_config(0, false);
    let mut p = line_pool(1_000);
    let mut r = line_record(800);
    p.record_reserve(&mut r, 500, &c.line_params).unwrap();
    assert_eq!(
        err_of(p.record_draw(&mut r, 501)),
        code(LiquidityError::ReservationExceeded)
    );
    p.record_draw(&mut r, 300).unwrap();
    assert_eq!(
        (r.reserved, r.principal_outstanding, r.consumed),
        (200, 300, 300)
    );
    assert_eq!(
        (
            p.cash,
            p.total_reserved,
            p.total_principal,
            p.total_consumed,
            p.total_borrowed
        ),
        (700, 200, 300, 300, 300)
    );
    // The last of the reservation can be drawn in full.
    p.record_draw(&mut r, 200).unwrap();
    assert_eq!((r.reserved, r.consumed, p.total_reserved), (0, 500, 0));
}

#[test]
fn a_year_of_reservation_fee_at_10_percent_is_exact() {
    let c = line_config(1_000, false);
    let mut p = line_pool(10_000_000);
    let mut r = line_record(5_000_000);
    p.record_reserve(&mut r, 1_000_000, &c.line_params).unwrap();
    p.accrue_line(YEAR, &c).unwrap();
    assert_eq!(p.fee_accumulator, 1_000 * YEAR as u128);
    assert_eq!(p.record_owed(&r).unwrap(), 100_000);
    // Nothing drawn: no interest.
    assert_eq!(p.rate_accumulator, 0);
    p.accrue_record(&mut r).unwrap();
    assert_eq!((r.fee_owed, r.fee_remainder), (100_000, 0));
    assert_eq!(p.total_fee_accrued, 100_000);
}

#[test]
fn zero_fee_rate_charges_nothing() {
    let c = line_config(0, false);
    let mut p = line_pool(10_000_000);
    let mut r = line_record(5_000_000);
    p.record_reserve(&mut r, 1_000_000, &c.line_params).unwrap();
    p.accrue_line(10 * YEAR, &c).unwrap();
    assert_eq!(p.fee_accumulator, 0);
    assert_eq!(p.fee_last_ts, 10 * YEAR);
    assert_eq!(p.record_owed(&r).unwrap(), 0);
}

#[test]
fn no_fee_runs_while_the_debt_pool_is_paused() {
    let mut c = line_config(1_000, false);
    let mut p = line_pool(10_000_000);
    let mut r = line_record(5_000_000);
    p.record_reserve(&mut r, 1_000_000, &c.line_params).unwrap();
    // A quarter running, half paused, a quarter running: 5%, not 10%.
    p.accrue_line(YEAR / 4, &c).unwrap();
    c.debt_paused = true;
    let (_, f) = p.accrue_line(3 * YEAR / 4, &c).unwrap();
    assert_eq!((f.rate_bps, f.accumulator_after), (0, f.accumulator_before));
    assert_eq!(p.record_owed(&r).unwrap(), 25_000);
    c.debt_paused = false;
    c.global_paused = true;
    p.accrue_line(3 * YEAR / 4 + 100, &c).unwrap();
    assert_eq!(p.record_owed(&r).unwrap(), 25_000);
    c.global_paused = false;
    // The unpause accrued the paused span at 0; the clock moved past it.
    assert_eq!(p.fee_last_ts, 3 * YEAR / 4 + 100);
    p.accrue_line(YEAR + 100, &c).unwrap();
    assert_eq!(p.record_owed(&r).unwrap(), 50_000);
}

#[test]
fn a_fee_change_applies_only_from_the_change() {
    let mut c = line_config(1_000, false);
    let mut p = line_pool(10_000_000);
    let mut r = line_record(5_000_000);
    p.record_reserve(&mut r, 1_000_000, &c.line_params).unwrap();
    // Half a year at 10%, accrued before the change, then half at 20%.
    p.accrue_line(YEAR / 2, &c).unwrap();
    c.line_params.reservation_fee_bps = 2_000;
    p.accrue_line(YEAR, &c).unwrap();
    assert_eq!(p.record_owed(&r).unwrap(), 50_000 + 100_000);
}

#[test]
fn a_draw_moves_the_charge_base_once() {
    // 1 USDaf reserved at a 10% fee for half a year, then drawn: the fee
    // stops and 10% interest starts at the same moment.
    let c = line_config(1_000, false);
    let mut p = line_pool(10_000_000);
    let mut r = line_record(5_000_000);
    p.record_reserve(&mut r, 1_000_000, &c.line_params).unwrap();
    p.accrue_line(YEAR / 2, &c).unwrap();
    p.record_draw(&mut r, 1_000_000).unwrap();
    assert_eq!((r.fee_owed, r.accrued_interest), (50_000, 0));
    p.accrue_line(YEAR, &c).unwrap();
    // Fee for the reserved half, interest for the drawn half, nothing twice.
    assert_eq!(p.record_owed(&r).unwrap(), 1_000_000 + 50_000 + 50_000);
    p.accrue_record(&mut r).unwrap();
    assert_eq!((r.fee_owed, r.accrued_interest), (50_000, 50_000));
}

#[test]
fn fee_owed_rounds_up_and_a_full_payment_collects_the_atom() {
    let c = line_config(100, false);
    let mut p = line_pool(10_000_000);
    let mut r = line_record(5_000_000);
    p.record_reserve(&mut r, 1_000_000, &c.line_params).unwrap();
    // One second at 1% on 1 USDaf is below one atom: one atom owed.
    p.accrue_line(1, &c).unwrap();
    assert_eq!(p.record_owed(&r).unwrap(), 1);
    let out = p.record_repay(&mut r, 1).unwrap();
    assert_eq!(
        (out.fee_part, out.interest_part, out.principal_part),
        (1, 0, 0)
    );
    assert_eq!((r.fee_owed, r.fee_remainder, r.total_fee_paid), (0, 0, 1));
    assert_eq!((p.total_fee_accrued, p.total_fee_repaid), (1, 1));
}

#[test]
fn repay_pays_fee_then_interest_then_principal_and_keeps_consumed() {
    let c = line_config(1_000, false);
    let mut p = line_pool(10_000_000);
    let mut r = line_record(5_000_000);
    p.record_reserve(&mut r, 2_000_000, &c.line_params).unwrap();
    p.accrue_line(YEAR / 2, &c).unwrap();
    p.record_draw(&mut r, 1_000_000).unwrap();
    p.accrue_line(YEAR, &c).unwrap();
    // Fee: 2 USDaf for half a year + 1 USDaf for half a year at 10% =
    // 150_000; interest: 1 USDaf for half a year at 10% = 50_000.
    assert_eq!(p.record_owed(&r).unwrap(), 1_000_000 + 150_000 + 50_000);
    let cash = p.cash;
    let out = p.record_repay(&mut r, 120_000).unwrap();
    assert_eq!(
        (out.fee_part, out.interest_part, out.principal_part),
        (120_000, 0, 0)
    );
    let out = p.record_repay(&mut r, 100_000).unwrap();
    assert_eq!(
        (out.fee_part, out.interest_part, out.principal_part),
        (30_000, 50_000, 20_000)
    );
    let out = p.record_repay(&mut r, 980_000).unwrap();
    assert_eq!(
        (
            out.fee_part,
            out.interest_part,
            out.principal_part,
            out.debt_after
        ),
        (0, 0, 980_000, 0)
    );
    // Consumed never falls, and a line record is never closed.
    assert_eq!((r.consumed, r.principal_outstanding), (1_000_000, 0));
    assert!(!out.closed);
    assert_eq!(p.cash, cash + 1_200_000);
    assert_eq!(
        (
            p.total_fee_repaid,
            p.total_interest_repaid,
            p.total_repaid_principal
        ),
        (150_000, 50_000, 1_000_000)
    );
}

#[test]
fn reserved_cash_is_neither_withdrawn_nor_lent_outside_its_reservation() {
    let c = line_config(0, false);
    let mut p = line_pool(1_000);
    let mut r = line_record(1_000);
    p.record_reserve(&mut r, 600, &c.line_params).unwrap();
    assert_eq!(
        err_of(p.record_withdraw(401)),
        code(LiquidityError::InsufficientFreeCash)
    );
    assert_eq!(
        err_of(p.record_withdraw(1_001)),
        code(LiquidityError::InsufficientPoolCash)
    );
    let mut other = record(0);
    assert_eq!(
        err_of(p.record_borrow(&mut other, 401)),
        code(LiquidityError::InsufficientPoolCash)
    );
    p.record_withdraw(400).unwrap();
    assert_eq!((p.cash, p.total_reserved), (600, 600));
    // The reservation can still be drawn in full.
    p.record_draw(&mut r, 600).unwrap();
    assert_eq!(p.cash, 0);
}

#[test]
fn a_record_ahead_of_the_fee_accumulator_is_refused() {
    let mut p = line_pool(1_000);
    let mut r = line_record(1_000);
    r.fee_checkpoint = 1;
    assert_eq!(
        err_of(p.accrue_record(&mut r)),
        code(LiquidityError::AccountingInvariant)
    );
    assert_eq!(
        err_of(DebtPool::record_fee_owed_at(&r, 0)),
        code(LiquidityError::AccountingInvariant)
    );
}

#[test]
fn a_record_with_a_written_off_loss_is_never_closed() {
    let params = config().debt_params;
    let mut p = pool(0, 0);
    p.cash = 10_000_000;
    let mut r = record(0);
    borrow(&mut p, &mut r, 3_000_000, 0, &params);
    let debt = p.record_debt(&r).unwrap();
    // The same repayment closes the record without a written-off loss...
    let (mut p2, mut r2) = (p.clone(), r.clone());
    assert!(repay(&mut p2, &mut r2, debt, 0, &params).closed);
    // ...and keeps it open while the record shows one.
    r.lender_loss_recorded = 1;
    let o = repay(&mut p, &mut r, debt, 0, &params);
    assert!(!o.closed, "the lenders' claim stays readable");
    assert_eq!(o.debt_after, 0);
}

#[test]
fn a_line_record_is_never_closed_even_when_it_owes_and_holds_nothing() {
    // Authorized, reserved, charged a fee, released in full, fee repaid:
    // nothing owed or held, nothing consumed, yet the record stays open so
    // its consent sequence and released capacity survive.
    let c = line_config(1_000, false);
    let mut p = line_pool(10_000_000);
    let mut r = line_record(5_000_000);
    p.record_reserve(&mut r, 1_000_000, &c.line_params).unwrap();
    p.accrue_line(YEAR, &c).unwrap();
    p.record_release(&mut r, 1_000_000, false).unwrap();
    let owed = p.record_owed(&r).unwrap();
    assert_eq!(owed, 100_000);
    let out = p.record_repay(&mut r, owed).unwrap();
    assert_eq!((out.fee_part, out.debt_after), (100_000, 0));
    assert_eq!((r.reserved, r.consumed, r.principal_outstanding), (0, 0, 0));
    assert!(!out.closed);
    assert_eq!(
        (r.released_never_drawn, r.consent_seq, r.authorized_limit),
        (1_000_000, 1, 5_000_000)
    );
    // An authorization alone also keeps a record open.
    let mut q = record(0);
    q.total_borrowed = 0;
    DebtPool::record_authorize(&mut q, 0, 1, false).unwrap();
    let mut p = line_pool(10_000_000);
    p.record_borrow(&mut q, 10).unwrap();
    assert!(!p.record_repay(&mut q, 10).unwrap().closed);
}

#[test]
fn auction_gate_checks_global_then_pause_then_flag() {
    // Every gate shut: the program-wide pause is reported first.
    let mut c = config();
    c.global_paused = true;
    c.auction_paused = true;
    c.auction_enabled = false;
    assert_eq!(err(c.require_auction_open()), code(LiquidityError::Paused));
    c.global_paused = false;
    assert_eq!(
        err(c.require_auction_open()),
        code(LiquidityError::AuctionPaused)
    );
    c.auction_paused = false;
    assert_eq!(
        err(c.require_auction_open()),
        code(LiquidityError::AuctionDisabled)
    );
    c.auction_enabled = true;
    c.require_auction_open().unwrap();
    // The debt pause does not touch auctions.
    c.debt_paused = true;
    c.require_auction_open().unwrap();
}

#[test]
fn auction_market_params_defaults_are_the_proposed_launch_values() {
    assert_eq!(
        AuctionMarketParams::default(),
        AuctionMarketParams {
            enabled: false,
            max_discount_bps: 1_500,
            ramp_secs: 7_200,
            sale_priority: 0,
            keeper_reward_bps: 0,
        }
    );
    AuctionMarketParams::default().validate().unwrap();
}

#[test]
fn auction_market_params_bounds() {
    let ok = AuctionMarketParams::default();
    for good in [
        AuctionMarketParams {
            max_discount_bps: 0,
            ..ok
        },
        AuctionMarketParams {
            max_discount_bps: 2_000,
            ..ok
        },
        AuctionMarketParams {
            ramp_secs: 60,
            ..ok
        },
        AuctionMarketParams {
            ramp_secs: 86_400,
            ..ok
        },
        AuctionMarketParams {
            enabled: true,
            sale_priority: u8::MAX,
            ..ok
        },
    ] {
        good.validate().unwrap();
    }
    for bad in [
        AuctionMarketParams {
            max_discount_bps: 2_001,
            ..ok
        },
        AuctionMarketParams {
            max_discount_bps: u16::MAX,
            ..ok
        },
        AuctionMarketParams { ramp_secs: 0, ..ok },
        AuctionMarketParams {
            ramp_secs: 59,
            ..ok
        },
        AuctionMarketParams {
            ramp_secs: 86_401,
            ..ok
        },
    ] {
        assert_eq!(
            err(bad.validate()),
            code(LiquidityError::InvalidAuctionParams)
        );
    }
    for reward in [1, 10_000, u16::MAX] {
        assert_eq!(
            err(AuctionMarketParams {
                keeper_reward_bps: reward,
                ..ok
            }
            .validate()),
            code(LiquidityError::KeeperRewardNotApproved)
        );
    }
    // A keeper reward is reported as such even when other fields are bad too.
    assert_eq!(
        err(AuctionMarketParams {
            keeper_reward_bps: 1,
            ramp_secs: 0,
            ..ok
        }
        .validate()),
        code(LiquidityError::KeeperRewardNotApproved)
    );
}

#[test]
fn auction_market_params_round_trip_through_the_account() {
    let mut m = AuctionMarket {
        version: 1,
        bump: 254,
        collateral_mint: Pubkey::new_unique(),
        enabled: false,
        max_discount_bps: 0,
        ramp_secs: 0,
        sale_priority: 0,
        keeper_reward_bps: 0,
        token_program: Pubkey::new_unique(),
        next_lot_id: 1,
        collateral_decimals: 8,
        reserved: [0; 31],
    };
    let p = AuctionMarketParams {
        enabled: true,
        max_discount_bps: 1_234,
        ramp_secs: 3_600,
        sale_priority: 7,
        keeper_reward_bps: 0,
    };
    m.set_params(&p);
    assert_eq!(m.params(), p);
}

/// Borsh writes an enum variant as a one-byte tag: its position.
fn tag<T: AnchorSerialize>(v: T) -> Vec<u8> {
    let mut out = Vec::new();
    v.serialize(&mut out).unwrap();
    out
}

#[test]
fn auction_enum_tags_are_pinned() {
    assert_eq!(tag(PauseScope::Global), vec![0]);
    assert_eq!(tag(PauseScope::Debt), vec![1]);
    assert_eq!(tag(PauseScope::Auction), vec![2]);
    assert_eq!(tag(LotKind::ForcedUncoveredLoss), vec![0]);
    assert_eq!(tag(LotKind::ForcedLiquidation), vec![1]);
    assert_eq!(tag(LotKind::Voluntary), vec![2]);
    assert_eq!(tag(LotCloseReason::Completed), vec![0]);
    assert_eq!(tag(LotCloseReason::CancelledByOwner), vec![1]);
    assert_eq!(tag(LotCloseReason::TriggerCleared), vec![2]);
    assert_eq!(tag(LotCloseReason::Unfillable), vec![3]);
    assert_eq!(tag(LotCloseReason::LiquidationEnded), vec![4]);
    assert_eq!(tag(LotCloseReason::Expired), vec![5]);
}

#[test]
fn auction_accounts_serialise_to_their_len() {
    let market = AuctionMarket {
        version: 1,
        bump: 255,
        collateral_mint: Pubkey::new_unique(),
        enabled: true,
        max_discount_bps: 1_500,
        ramp_secs: 7_200,
        sale_priority: 1,
        keeper_reward_bps: 0,
        token_program: Pubkey::new_unique(),
        next_lot_id: 1,
        collateral_decimals: 8,
        reserved: [0; 31],
    };
    let lot = CollateralLot {
        version: 1,
        bump: 255,
        trader_account: Pubkey::new_unique(),
        collateral_mint: Pubkey::new_unique(),
        lot_id: 1,
        kind: LotKind::Voluntary,
        liquidation_event: Pubkey::default(),
        opened_ts: 1,
        max_discount_bps: 1_500,
        ramp_secs: 7_200,
        haircut_bps: 1_000,
        target_proceeds: 0,
        quantity_locked: 1,
        quantity_sold: 0,
        proceeds_total: 0,
        min_price_6dec: 0,
        expiry_ts: 0,
        fills: 0,
        rent_payer: Pubkey::new_unique(),
        collateral_decimals: 9,
        reserved: [0; 31],
    };
    let mut buf = Vec::new();
    market.try_serialize(&mut buf).unwrap();
    assert_eq!(buf.len(), AuctionMarket::LEN);
    assert_eq!(&buf[..8], AuctionMarket::DISCRIMINATOR);
    buf.clear();
    lot.try_serialize(&mut buf).unwrap();
    assert_eq!(buf.len(), CollateralLot::LEN);
    assert_eq!(&buf[..8], CollateralLot::DISCRIMINATOR);
    // `kind` is one byte right after the lot id: 8 + 2 + 64 + 8.
    assert_eq!(buf[82], 2);
}

#[test]
fn auction_market_field_offsets_are_pinned() {
    // Offsets include the 8-byte discriminator.
    let mint = Pubkey::new_from_array([3; 32]);
    let program = Pubkey::new_from_array([5; 32]);
    let m = AuctionMarket {
        version: 1,
        bump: 0xFE,
        collateral_mint: mint,
        enabled: true,
        max_discount_bps: 0x0102,
        ramp_secs: 0x0304_0506,
        sale_priority: 0x07,
        keeper_reward_bps: 0x0809,
        token_program: program,
        next_lot_id: 0x5555_6666_7777_8888,
        collateral_decimals: 0x09,
        reserved: [0; 31],
    };
    let mut buf = Vec::new();
    m.try_serialize(&mut buf).unwrap();
    assert_eq!(buf.len(), AuctionMarket::LEN);
    assert_eq!((buf[8], buf[9]), (1, 0xFE), "version, bump");
    assert_eq!(&buf[10..42], mint.as_ref());
    assert_eq!(buf[42], 1, "enabled");
    assert_eq!(u16::from_le_bytes(at(&buf, 43)), 0x0102);
    assert_eq!(u32::from_le_bytes(at(&buf, 45)), 0x0304_0506);
    assert_eq!(buf[49], 0x07, "sale_priority");
    assert_eq!(u16::from_le_bytes(at(&buf, 50)), 0x0809);
    assert_eq!(&buf[52..84], program.as_ref());
    assert_eq!(u64::from_le_bytes(at(&buf, 84)), 0x5555_6666_7777_8888);
    assert_eq!(buf[92], 0x09, "collateral_decimals");
    assert_eq!(&buf[93..], &[0u8; 31]);
}

#[test]
fn collateral_lot_field_offsets_are_pinned() {
    // Offsets include the 8-byte discriminator.
    let (trader, mint) = (
        Pubkey::new_from_array([3; 32]),
        Pubkey::new_from_array([4; 32]),
    );
    let (event, payer) = (
        Pubkey::new_from_array([5; 32]),
        Pubkey::new_from_array([6; 32]),
    );
    let lot = CollateralLot {
        version: 1,
        bump: 0xFE,
        trader_account: trader,
        collateral_mint: mint,
        lot_id: 0x0101_0202_0303_0404,
        kind: LotKind::ForcedLiquidation,
        liquidation_event: event,
        opened_ts: 0x0505_0606_0707_0808,
        max_discount_bps: 0x0102,
        ramp_secs: 0x0304_0506,
        haircut_bps: 0x0708,
        target_proceeds: 0x1111,
        quantity_locked: 0x2222,
        quantity_sold: 0x3333,
        proceeds_total: 0x4444,
        min_price_6dec: 0x5555,
        expiry_ts: 0x6666,
        fills: 0x0909_0A0A,
        rent_payer: payer,
        collateral_decimals: 0x07,
        reserved: [0; 31],
    };
    let mut buf = Vec::new();
    lot.try_serialize(&mut buf).unwrap();
    assert_eq!(buf.len(), CollateralLot::LEN);
    assert_eq!((buf[8], buf[9]), (1, 0xFE), "version, bump");
    assert_eq!(&buf[10..42], trader.as_ref());
    assert_eq!(&buf[42..74], mint.as_ref());
    assert_eq!(u64::from_le_bytes(at(&buf, 74)), 0x0101_0202_0303_0404);
    assert_eq!(buf[82], 1, "kind");
    assert_eq!(&buf[83..115], event.as_ref());
    assert_eq!(i64::from_le_bytes(at(&buf, 115)), 0x0505_0606_0707_0808);
    assert_eq!(u16::from_le_bytes(at(&buf, 123)), 0x0102);
    assert_eq!(u32::from_le_bytes(at(&buf, 125)), 0x0304_0506);
    assert_eq!(u16::from_le_bytes(at(&buf, 129)), 0x0708);
    assert_eq!(u64::from_le_bytes(at(&buf, 131)), 0x1111);
    assert_eq!(u64::from_le_bytes(at(&buf, 139)), 0x2222);
    assert_eq!(u64::from_le_bytes(at(&buf, 147)), 0x3333);
    assert_eq!(u64::from_le_bytes(at(&buf, 155)), 0x4444);
    assert_eq!(u64::from_le_bytes(at(&buf, 163)), 0x5555);
    assert_eq!(i64::from_le_bytes(at(&buf, 171)), 0x6666);
    assert_eq!(u32::from_le_bytes(at(&buf, 179)), 0x0909_0A0A);
    assert_eq!(&buf[183..215], payer.as_ref());
    assert_eq!(buf[215], 0x07, "collateral_decimals");
    assert_eq!(&buf[216..], &[0u8; 31]);
}

#[test]
fn lot_remaining_and_target() {
    let mut lot = CollateralLot {
        version: 1,
        bump: 0,
        trader_account: Pubkey::default(),
        collateral_mint: Pubkey::default(),
        lot_id: 1,
        kind: LotKind::Voluntary,
        liquidation_event: Pubkey::default(),
        opened_ts: 0,
        max_discount_bps: 0,
        ramp_secs: 60,
        haircut_bps: 0,
        target_proceeds: 0,
        quantity_locked: 10,
        quantity_sold: 4,
        proceeds_total: 0,
        min_price_6dec: 0,
        expiry_ts: 0,
        fills: 0,
        rent_payer: Pubkey::default(),
        collateral_decimals: 6,
        reserved: [0; 31],
    };
    assert_eq!(lot.remaining().unwrap(), 6);
    assert!(!lot.has_target());
    lot.target_proceeds = 1;
    assert!(lot.has_target());
    // Sold above locked can only come from a broken invariant: refused.
    lot.quantity_sold = 11;
    assert_eq!(
        err(lot.remaining().map(|_| ())),
        code(LiquidityError::AccountingInvariant)
    );
}

#[test]
fn lot_ids_count_up_and_refuse_to_wrap() {
    let mut m = AuctionMarket {
        version: 1,
        bump: 255,
        collateral_mint: Pubkey::new_unique(),
        enabled: true,
        max_discount_bps: 1_500,
        ramp_secs: 7_200,
        sale_priority: 0,
        keeper_reward_bps: 0,
        token_program: Pubkey::new_unique(),
        next_lot_id: 1,
        collateral_decimals: 8,
        reserved: [0; 31],
    };
    assert_eq!(m.take_lot_id().unwrap(), 1);
    assert_eq!(m.take_lot_id().unwrap(), 2);
    assert_eq!(m.next_lot_id, 3);
    m.next_lot_id = u64::MAX - 1;
    assert_eq!(m.take_lot_id().unwrap(), u64::MAX - 1);
    // The last id cannot be taken: the counter would wrap to 0 and reuse ids.
    assert_eq!(
        err(m.take_lot_id().map(|_| ())),
        code(LiquidityError::MathOverflow)
    );
    assert_eq!(m.next_lot_id, u64::MAX);
}

fn fill_lot_fixture() -> CollateralLot {
    CollateralLot {
        version: 1,
        bump: 0,
        trader_account: Pubkey::default(),
        collateral_mint: Pubkey::default(),
        lot_id: 1,
        kind: LotKind::ForcedUncoveredLoss,
        liquidation_event: Pubkey::default(),
        opened_ts: 0,
        max_discount_bps: 0,
        ramp_secs: 60,
        haircut_bps: 0,
        target_proceeds: u64::MAX,
        quantity_locked: u64::MAX,
        quantity_sold: 0,
        proceeds_total: 0,
        min_price_6dec: 0,
        expiry_ts: 0,
        fills: 0,
        rent_payer: Pubkey::default(),
        collateral_decimals: 6,
        reserved: [0; 31],
    }
}

#[test]
fn lot_fill_totals_add_up_and_refuse_to_wrap() {
    let mut lot = fill_lot_fixture();
    lot.record_fill(10, 25).unwrap();
    lot.record_fill(5, 7).unwrap();
    assert_eq!(
        (lot.quantity_sold, lot.proceeds_total, lot.fills),
        (15, 32, 2)
    );

    let overflow = code(LiquidityError::MathOverflow);
    let mut l = fill_lot_fixture();
    l.proceeds_total = u64::MAX;
    assert_eq!(err(l.record_fill(1, 1)), overflow);
    let mut l = fill_lot_fixture();
    l.fills = u32::MAX;
    assert_eq!(err(l.record_fill(1, 1)), overflow);
    let mut l = fill_lot_fixture();
    l.quantity_sold = u64::MAX;
    assert_eq!(err(l.record_fill(1, 0)), overflow);
    // At the edge the totals still add.
    let mut l = fill_lot_fixture();
    l.proceeds_total = u64::MAX - 1;
    l.fills = u32::MAX - 1;
    l.record_fill(1, 1).unwrap();
    assert_eq!((l.proceeds_total, l.fills), (u64::MAX, u32::MAX));
}

#[test]
fn a_write_off_records_fee_interest_and_principal_and_releases_the_reservation() {
    let mut p = pool(500, 0);
    p.total_accrued_interest = 7;
    p.total_reserved = 40;
    let mut r = record(500);
    r.accrued_interest = 7;
    r.interest_remainder = 1;
    r.fee_owed = 3;
    r.reserved = 40;
    let cash = p.cash;
    // Fee 3, interest 8 (7 and the rounded-up remainder), principal 500.
    let w = p.record_write_off(&mut r, u64::MAX, u64::MAX, false).unwrap();
    assert_eq!((w.fee, w.interest, w.principal, w.released, w.debt_after), (3, 8, 500, 40, 0));
    assert_eq!((r.principal_outstanding, r.accrued_interest, r.interest_remainder, r.fee_owed, r.reserved), (0, 0, 0, 0, 0));
    assert_eq!(r.released_never_drawn, 40, "kept while re-reservation is off");
    assert_eq!((p.total_principal, p.total_accrued_interest, p.total_reserved), (0, 0, 0));
    assert_eq!((p.total_lender_loss, r.lender_loss_recorded), (511, 511));
    assert_eq!(p.cash, cash, "no money moves");
    // Nothing left: refused.
    assert_eq!(
        err_of(p.record_write_off(&mut r, u64::MAX, u64::MAX, false)),
        code(LiquidityError::NothingToRepay)
    );
}

#[test]
fn a_write_off_books_the_rounded_atoms_like_a_repayment() {
    // Fee 3 with a remainder and interest 7 with a remainder: each is owed
    // rounded up (4 and 8). Nothing was repaid, so after the write-off the
    // lenders' loss is exactly the lifetime fee, interest and principal.
    let mut p = pool(500, 0);
    p.total_accrued_interest = 7;
    p.total_interest_accrued = 7;
    p.total_fee_accrued = 3;
    let mut r = record(500);
    r.accrued_interest = 7;
    r.interest_remainder = 1;
    r.fee_owed = 3;
    r.fee_remainder = 1;
    let w = p.record_write_off(&mut r, u64::MAX, u64::MAX, false).unwrap();
    assert_eq!((w.fee, w.interest, w.principal), (4, 8, 500));
    assert_eq!((p.total_fee_accrued, p.total_interest_accrued), (4, 8), "the rounded atoms join the lifetime totals");
    assert_eq!(p.total_lender_loss, p.total_fee_accrued + p.total_interest_accrued + 500, "no drift");
    assert_eq!((p.total_principal, p.total_accrued_interest), (0, 0));
    // Partial: the fee cap stops short, so no remainder atom is booked.
    let mut p = pool(500, 0);
    p.total_accrued_interest = 7;
    p.total_interest_accrued = 7;
    p.total_fee_accrued = 3;
    let mut r = record(500);
    r.accrued_interest = 7;
    r.interest_remainder = 1;
    r.fee_owed = 3;
    r.fee_remainder = 1;
    let w = p.record_write_off(&mut r, 0, 2, false).unwrap();
    assert_eq!((w.fee, w.interest, w.principal), (2, 0, 0));
    assert_eq!((p.total_fee_accrued, p.total_interest_accrued), (3, 7));
    assert_eq!((r.fee_owed, r.fee_remainder), (1, 1));
}

#[test]
fn a_write_off_stops_at_its_caps_fee_first() {
    let mut p = pool(500, 0);
    p.total_accrued_interest = 10;
    let mut r = record(500);
    r.accrued_interest = 10;
    r.fee_owed = 4;
    let w = p.record_write_off(&mut r, 100, 6, true).unwrap();
    assert_eq!((w.fee, w.interest, w.principal), (4, 2, 100));
    assert_eq!((r.fee_owed, r.accrued_interest, r.principal_outstanding), (0, 8, 400));
    assert_eq!((p.total_accrued_interest, p.total_principal), (8, 400));
    assert_eq!(w.debt_after, 408);
    assert_eq!(p.total_lender_loss, 106);
}

#[test]
fn a_recovered_loss_returns_to_cash_and_leaves_the_written_off_totals() {
    let mut p = pool(500, 0);
    let mut r = record(500);
    p.record_write_off(&mut r, u64::MAX, u64::MAX, false).unwrap();
    assert_eq!((p.total_lender_loss, r.lender_loss_recorded), (500, 500));
    let cash = p.cash;
    // Zero, and more than the record wrote off, are refused; nothing changes.
    assert_eq!(err_of(p.record_loss_recovery(&mut r, 0)), code(LiquidityError::ZeroAmount));
    assert_eq!(
        err_of(p.record_loss_recovery(&mut r, 501)),
        code(LiquidityError::LenderLossNotRecorded)
    );
    assert_eq!((p.cash, p.total_lender_loss, r.lender_loss_recorded), (cash, 500, 500));
    p.record_loss_recovery(&mut r, 120).unwrap();
    assert_eq!((p.cash, p.total_lender_loss, r.lender_loss_recorded), (cash + 120, 380, 380));
    assert_eq!(p.total_lender_loss_recovered, 120);
    // Exactly the rest: the record holds no written-off loss any more.
    p.record_loss_recovery(&mut r, 380).unwrap();
    assert_eq!((p.total_lender_loss, r.lender_loss_recorded, p.total_lender_loss_recovered), (0, 0, 500));
    assert_eq!(p.cash, cash + 500);
    assert_eq!(err_of(p.record_loss_recovery(&mut r, 1)), code(LiquidityError::LenderLossNotRecorded));
    // A pool total below the record's (another record's loss was recovered
    // through a books error) still refuses rather than underflowing.
    let mut p = pool(500, 0);
    let mut r = record(500);
    p.record_write_off(&mut r, u64::MAX, u64::MAX, false).unwrap();
    p.total_lender_loss = 10;
    assert_eq!(err_of(p.record_loss_recovery(&mut r, 11)), code(LiquidityError::LenderLossNotRecorded));
}

#[test]
fn an_auction_fee_joins_the_pool_cash() {
    let mut p = pool(0, 0);
    let cash = p.cash;
    p.record_auction_fee(25).unwrap();
    assert_eq!((p.cash, p.total_auction_fees), (cash + 25, 25));
    assert_eq!(
        err_of(p.record_auction_fee(0)),
        code(LiquidityError::ZeroAmount)
    );
}

#[test]
fn sale_fees_are_bounded() {
    use crate::instructions::admin::set_sale_fees::{check_sale_fees, SaleFeesArgs};
    let ok = |a, b| check_sale_fees(&SaleFeesArgs { sale_liquidation_fee_bps: a, auction_fee_bps: b });
    ok(0, 0).unwrap();
    ok(crate::constants::MAX_SALE_FEE_BPS, crate::constants::MAX_SALE_FEE_BPS).unwrap();
    for (a, b) in [(crate::constants::MAX_SALE_FEE_BPS + 1, 0), (0, crate::constants::MAX_SALE_FEE_BPS + 1)] {
        assert_eq!(err(ok(a, b)), code(LiquidityError::InvalidAuctionParams));
    }
}
