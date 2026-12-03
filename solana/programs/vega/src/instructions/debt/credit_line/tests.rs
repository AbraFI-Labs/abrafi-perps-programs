use super::*;
use crate::instructions::collateral::collateral_value::cross_equity;
use crate::instructions::debt::debt_margin::LineMargin;
use crate::math::clearing_funding::FundingCashState;
use crate::math::collateral::CollateralValue;
use crate::state::config::{COLLATERAL_RECOGNITION_LINE_CAPPED, COLLATERAL_RECOGNITION_OFF};

/// One USDaf in atoms, and in cash units.
const USDAF: u64 = 1_000_000;
const CASH: u128 = USDAF as u128 * BASE_SCALE as u128;

fn code(e: Error) -> u32 {
    match e {
        Error::AnchorError(a) => a.error_code_number,
        Error::ProgramError(p) => panic!("unexpected program error {p:?}"),
    }
}

fn usd(n: u64) -> i128 {
    i128::from(n) * CASH as i128
}

fn line(debt: u128, principal: u64, reserved: u64, recognition: u8) -> LineMargin {
    LineMargin {
        debt,
        principal,
        reserved,
        recognition,
    }
}

#[test]
fn reservation_targets_must_rise_by_at_least_the_step() {
    assert_eq!(reserve_amount(0, 1, 0).unwrap(), 1);
    assert_eq!(reserve_amount(300, 800, 0).unwrap(), 500);
    let nothing = u32::from(CreditLineError::NothingToReserve);
    // A resent reservation finds R at its target: nothing to reserve.
    assert_eq!(code(reserve_amount(800, 800, 0).unwrap_err()), nothing);
    assert_eq!(code(reserve_amount(800, 799, 0).unwrap_err()), nothing);
    assert_eq!(code(reserve_amount(0, 0, 0).unwrap_err()), nothing);
    // The step: exactly the step passes, one atom short refuses.
    let step = 10 * USDAF;
    assert_eq!(reserve_amount(5, 5 + step, step).unwrap(), step);
    assert_eq!(
        code(reserve_amount(5, 4 + step, step).unwrap_err()),
        u32::from(CreditLineError::ReserveStepTooSmall)
    );
    // NothingToReserve before the step.
    assert_eq!(code(reserve_amount(5, 5, step).unwrap_err()), nothing);
    assert_eq!(reserve_amount(0, u64::MAX, u64::MAX).unwrap(), u64::MAX);
}

#[test]
fn release_targets_must_fall() {
    assert_eq!(release_amount(400, 300).unwrap(), 100);
    assert_eq!(release_amount(400, 0).unwrap(), 400);
    let nothing = u32::from(CreditLineError::NothingToRelease);
    assert_eq!(code(release_amount(400, 400).unwrap_err()), nothing);
    assert_eq!(code(release_amount(400, 401).unwrap_err()), nothing);
    assert_eq!(code(release_amount(0, 0).unwrap_err()), nothing);
}

#[test]
fn the_floor_is_the_uncovered_loss_rounded_up_while_the_consent_is_live() {
    assert_eq!(release_floor(0, true).unwrap(), 0);
    assert_eq!(release_floor(1, true).unwrap(), 1);
    let scale = BASE_SCALE as u128;
    assert_eq!(release_floor(scale, true).unwrap(), 1);
    assert_eq!(release_floor(scale + 1, true).unwrap(), 2);
    assert_eq!(release_floor(200 * CASH, true).unwrap(), 200 * USDAF);
    // No live consent: no draw can use R, so no floor.
    assert_eq!(release_floor(200 * CASH, false).unwrap(), 0);
    assert_eq!(release_floor(u128::MAX, false).unwrap(), 0);
    assert_eq!(
        code(release_floor(u128::MAX, true).unwrap_err()),
        u32::from(VegaError::MathOverflow)
    );
}

/// The worked example after the partial close: cash 0, P 400 drawn, R 400, H 800, an
/// unrealized loss of 200 (counted here as cash, as the margin test adds it
/// to cross equity), initial margin 100, recognition on. Release to R = 300
/// gives equity 100: it passes the margin test and the floor of 0. One atom
/// lower fails the margin test; a pending loss above the target fails the
/// floor first.
#[test]
fn worked_release_to_300_passes_and_one_atom_less_fails() {
    let values = [CollateralValue {
        value: 800 * CASH,
        share_bps: 10_000,
    }];
    let cash = FundingCashState {
        cash_numerator: usd(0) - usd(200),
        remainder: 0,
    };
    let required = usd(100);
    let margin = |target: u64| {
        let l = line(
            400 * CASH,
            400 * USDAF,
            target,
            COLLATERAL_RECOGNITION_LINE_CAPPED,
        );
        let equity = cross_equity(cash, &values, &l).unwrap().cash_numerator;
        CrossMargin {
            equity,
            required,
            maintenance: 0,
        }
    };
    // Before: min(800, 400 + 400) − 400 − 200 = 200.
    assert_eq!(margin(400 * USDAF).equity, usd(200));
    let at = margin(300 * USDAF);
    assert_eq!(at.equity, usd(100));
    let floor = release_floor(0, true).unwrap();
    require_release_allowed(300 * USDAF, floor, at).unwrap();
    assert_eq!(
        release_amount(400 * USDAF, 300 * USDAF).unwrap(),
        100 * USDAF
    );
    let below = margin(300 * USDAF - 1);
    assert_eq!(below.equity, usd(100) - BASE_SCALE);
    assert_eq!(
        code(require_release_allowed(300 * USDAF - 1, floor, below).unwrap_err()),
        u32::from(CreditLineError::ReleaseFailsMargin)
    );
    // A realized loss of 300 USDaf not yet drawn: the floor is 300, so the
    // same release passes at 300 and one atom less fails the floor first.
    let floor = release_floor(300 * CASH, true).unwrap();
    require_release_allowed(300 * USDAF, floor, at).unwrap();
    assert_eq!(
        code(require_release_allowed(300 * USDAF - 1, floor, below).unwrap_err()),
        u32::from(CreditLineError::ReleaseBelowFloor)
    );
    // Consent expired: no floor; the margin test still decides.
    let floor = release_floor(300 * CASH, false).unwrap();
    assert_eq!(
        code(require_release_allowed(300 * USDAF - 1, floor, below).unwrap_err()),
        u32::from(CreditLineError::ReleaseFailsMargin)
    );
}

/// The margin test always runs: with recognition off the reservation does
/// not enter equity, so the release leaves equity as it was, and still an
/// account below cross initial margin keeps its R (rule: keep R if either
/// test fails). At initial margin the release passes; the floor still
/// applies first.
#[test]
fn a_release_below_initial_margin_is_refused_even_when_equity_is_unchanged() {
    let values = [CollateralValue {
        value: 800 * CASH,
        share_bps: 10_000,
    }];
    let cash = FundingCashState {
        cash_numerator: usd(0),
        remainder: 0,
    };
    let eq = |target: u64| {
        let l = line(0, 0, target, COLLATERAL_RECOGNITION_OFF);
        cross_equity(cash, &values, &l).unwrap().cash_numerator
    };
    assert_eq!(eq(800 * USDAF), usd(800));
    assert_eq!(eq(0), usd(800), "recognition off: R does not move equity");
    let margin = |required: i128| CrossMargin {
        equity: usd(800),
        required,
        maintenance: 0,
    };
    let fails = u32::from(CreditLineError::ReleaseFailsMargin);
    assert_eq!(
        code(require_release_allowed(0, 0, margin(usd(800) + 1)).unwrap_err()),
        fails,
        "one cash unit below initial margin"
    );
    require_release_allowed(0, 0, margin(usd(800))).unwrap();
    require_release_allowed(0, 0, margin(0)).unwrap();
    // The floor is checked first.
    assert_eq!(
        code(require_release_allowed(0, 1, margin(usd(800) + 1)).unwrap_err()),
        u32::from(CreditLineError::ReleaseBelowFloor)
    );
    // Negative equity (collateral below the debt) with the consent expired
    // (no floor): keeping R does not help, but it is still refused.
    let below = CrossMargin {
        equity: -usd(100),
        required: usd(50),
        maintenance: 0,
    };
    let floor = release_floor(500 * CASH, false).unwrap();
    assert_eq!(floor, 0);
    assert_eq!(
        code(require_release_allowed(0, floor, below).unwrap_err()),
        fails
    );
}

/// The read back after a line CPI: the record must exist at its canonical
/// address and hold exactly the target, else `CreditLineMismatch`.
#[test]
fn the_record_read_back_must_hold_the_target() {
    use anchor_lang::{AccountSerialize, Discriminator};
    use vega_liquidity::state::BorrowRecord;
    let trader = Pubkey::new_unique();
    let pool = debt_margin::debt_pool_address(&Pubkey::new_unique());
    let record_key = debt_margin::borrow_record_address(&pool, &trader);
    let record_bytes = |reserved: u64| {
        let mut data = vec![0u8; BorrowRecord::LEN];
        data[..8].copy_from_slice(BorrowRecord::DISCRIMINATOR);
        let mut r = BorrowRecord::try_deserialize(&mut data.as_slice()).unwrap();
        r.pool = pool;
        r.trader_account = trader;
        r.reserved = reserved;
        r.bump = Pubkey::find_program_address(
            &[b"borrow", pool.as_ref(), trader.as_ref()],
            &vega_liquidity::ID,
        )
        .1;
        let mut out = Vec::new();
        r.try_serialize(&mut out).unwrap();
        out
    };
    let check = |owner: Pubkey, data: Vec<u8>, target: u64| -> Result<()> {
        let (mut l1, mut l2, mut l3, mut l4) = (0u64, 0u64, 0u64, 0u64);
        let (mut d1, mut d2, mut d3, mut d4) = (vec![], vec![], vec![], data);
        let other = Pubkey::new_unique();
        let program = vega_liquidity::ID;
        let system = anchor_lang::system_program::ID;
        let liquidity = debt_margin::liquidity_program();
        let any = AccountInfo::new(&other, false, false, &mut l1, &mut d1, &system, false, 0);
        let pool_ai = AccountInfo::new(&pool, false, true, &mut l2, &mut d2, &liquidity, false, 0);
        let trader_ai =
            AccountInfo::new(&trader, false, false, &mut l3, &mut d3, &program, false, 0);
        let record_ai =
            AccountInfo::new(&record_key, false, true, &mut l4, &mut d4, &owner, false, 0);
        LineCpi {
            program: &any,
            config: &any,
            caller: &any,
            caller_bump: 0,
            debt_pool: &pool_ai,
            trader_account: &trader_ai,
            borrow_record: &record_ai,
        }
        .require_reserved(target)
    };
    let liquidity = debt_margin::liquidity_program();
    check(liquidity, record_bytes(300), 300).unwrap();
    let mismatch = u32::from(CreditLineError::CreditLineMismatch);
    assert_eq!(
        code(check(liquidity, record_bytes(299), 300).unwrap_err()),
        mismatch
    );
    assert_eq!(
        code(check(liquidity, record_bytes(301), 300).unwrap_err()),
        mismatch
    );
    // No record at the address.
    assert_eq!(
        code(check(anchor_lang::system_program::ID, vec![], 0).unwrap_err()),
        mismatch
    );
}

/// `CreditLineChangeReason` is append-only: its Borsh tags are pinned.
#[test]
fn credit_line_change_reason_tags_are_pinned() {
    use crate::events::CreditLineChangeReason as R;
    use anchor_lang::AnchorSerialize;
    assert_eq!(R::PreTrade.try_to_vec().unwrap(), vec![0]);
    assert_eq!(R::SettlerRelease.try_to_vec().unwrap(), vec![1]);
}

/// The release floor values the trader's shares at the release's rate: a
/// bucket of 1,000 USDaf of shares beside a 980 USDaf loss has no floor at
/// par (the shares cover the loss) but a floor of 30 USDaf at 0.95 (950 of
/// shares against 980), rounded up to whole atoms. With no live consent
/// there is no floor at any rate.
#[test]
fn release_floor_counts_the_shares_at_the_rate() {
    const PAR: u64 = 1_000_000_000;
    let split = crate::state::funding::FundingCash {
        shares: usd(1_000),
        usd_cash: -usd(980),
        ..Default::default()
    };
    assert_eq!(release_floor_at(&split, PAR, true).unwrap(), 0, "par");
    assert_eq!(release_floor_at(&split, 950_000_000, true).unwrap(), 30 * USDAF, "0.95");
    // At 0.98 the shares cover the loss exactly; with the rate lowered by
    // one unit they are one USD atom short (rounded up).
    assert_eq!(release_floor_at(&split, 980_000_000, true).unwrap(), 0, "0.98 covers exactly");
    assert_eq!(release_floor_at(&split, 979_999_999, true).unwrap(), 1, "just below 0.98");
    assert_eq!(release_floor_at(&split, 950_000_000, false).unwrap(), 0, "no consent");
    let shares_only = crate::state::funding::FundingCash { shares: usd(10), ..Default::default() };
    assert_eq!(release_floor_at(&shares_only, 500_000_000, true).unwrap(), 0, "no loss");
}
