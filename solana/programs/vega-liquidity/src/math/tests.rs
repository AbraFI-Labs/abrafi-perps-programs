use super::*;

fn params() -> DebtParams {
    DebtParams {
        base_rate_bps: 500,
        slope_bps: 2_000,
        kink_utilisation_bps: DEFAULT_KINK_UTILISATION_BPS,
        min_borrow: 1,
        max_debt_per_record: 0,
    }
}

fn code(r: Result<impl std::fmt::Debug>) -> u32 {
    match r.unwrap_err() {
        Error::AnchorError(e) => e.error_code_number,
        e => panic!("{e:?}"),
    }
}

fn overflow() -> u32 {
    LiquidityError::MathOverflow.into()
}

// ---------------------------------------------------------------- mul_div

#[test]
fn mul_div_small_and_exact() {
    assert_eq!(mul_div_floor(0, 5, 3).unwrap(), 0);
    assert_eq!(mul_div_floor(7, 3, 2).unwrap(), 10);
    assert_eq!(mul_div_ceil(7, 3, 2).unwrap(), 11);
    assert_eq!(mul_div_ceil(6, 3, 2).unwrap(), 9);
    assert_eq!(mul_div_floor(1, 1, 1).unwrap(), 1);
}

#[test]
fn mul_div_uses_wide_intermediate() {
    // u128::MAX * u128::MAX / u128::MAX: the product needs 256 bits.
    assert_eq!(
        mul_div_floor(u128::MAX, u128::MAX, u128::MAX).unwrap(),
        u128::MAX
    );
    assert_eq!(
        mul_div_ceil(u128::MAX, u128::MAX, u128::MAX).unwrap(),
        u128::MAX
    );
    // 2^127 * 4 / 8 = 2^126.
    assert_eq!(mul_div_floor(1 << 127, 4, 8).unwrap(), 1 << 126);
    // (2^128 - 1) * 3 / 2 does not fit.
    assert_eq!(code(mul_div_floor(u128::MAX, 3, 2)), overflow());
    // A quotient of exactly u128::MAX with no remainder still fits.
    assert_eq!(mul_div_ceil(u128::MAX, 2, 2).unwrap(), u128::MAX);
}

#[test]
fn mul_div_by_zero_fails() {
    assert_eq!(code(mul_div_floor(1, 1, 0)), overflow());
    assert_eq!(code(mul_div_ceil(0, 0, 0)), overflow());
}

// ---------------------------------------------------------------- params

#[test]
fn debt_params_bounds() {
    validate_debt_params(&params()).unwrap();
    let bad = |f: fn(&mut DebtParams)| {
        let mut p = params();
        f(&mut p);
        assert_eq!(
            code(validate_debt_params(&p)),
            u32::from(LiquidityError::InvalidRateParams)
        );
    };
    bad(|p| p.base_rate_bps = 0);
    // Curve sum: base + slope <= MAX_RATE_BPS (one over refuses).
    bad(|p| p.slope_bps = MAX_RATE_BPS - p.base_rate_bps + 1);
    bad(|p| p.base_rate_bps = MAX_RATE_BPS + 1);
    bad(|p| {
        p.base_rate_bps = u32::MAX;
        p.slope_bps = u32::MAX;
    });
    bad(|p| p.kink_utilisation_bps = 0);
    bad(|p| p.kink_utilisation_bps = 10_000);
    bad(|p| p.min_borrow = 0);
    // At most 1 USDaf.
    bad(|p| p.min_borrow = MAX_MIN_BORROW + 1);
    bad(|p| {
        p.min_borrow = 10;
        p.max_debt_per_record = 9;
    });
    // The per-record debt cap is unread (the line's cap is
    // `LineParams::max_line_per_record`): any non-zero value is refused, so
    // nobody believes it caps a line.
    bad(|p| p.max_debt_per_record = 1);
    bad(|p| p.max_debt_per_record = p.min_borrow);
    bad(|p| p.max_debt_per_record = u64::MAX);
    // Edges that pass: the sum exactly at the bound, a flat curve, and a
    // base equal to the bound with no slope.
    let mut p = params();
    p.slope_bps = MAX_RATE_BPS - p.base_rate_bps;
    p.kink_utilisation_bps = 1;
    validate_debt_params(&p).unwrap();
    p.kink_utilisation_bps = 9_999;
    p.slope_bps = 0;
    p.base_rate_bps = MAX_RATE_BPS;
    p.max_debt_per_record = 0;
    validate_debt_params(&p).unwrap();
    p.base_rate_bps = 1;
    validate_debt_params(&p).unwrap();
    p.min_borrow = MAX_MIN_BORROW;
    p.max_debt_per_record = 0;
    validate_debt_params(&p).unwrap();
}

#[test]
fn min_borrow_bound_is_one_usdaf() {
    assert_eq!(MAX_MIN_BORROW, 1_000_000);
    assert_eq!(MAX_RESERVATION_FEE_BPS, 10_000);
}

#[test]
fn line_params_bounds() {
    let invalid = u32::from(LiquidityError::InvalidLineParams);
    let ok = LineParams::default();
    validate_line_params(&ok, 0).unwrap();
    validate_line_params(&ok, MAX_MIN_BORROW).unwrap();
    // Fee up to 100% a year.
    let mut p = ok;
    p.reservation_fee_bps = 10_000;
    validate_line_params(&p, 1).unwrap();
    p.reservation_fee_bps = 10_001;
    assert_eq!(code(validate_line_params(&p, 1)), invalid);
    p.reservation_fee_bps = u16::MAX;
    assert_eq!(code(validate_line_params(&p, 1)), invalid);
    // Per-record cap: 0 (none) or at least min_borrow.
    let mut p = ok;
    p.max_line_per_record = 1_000;
    validate_line_params(&p, 1_000).unwrap();
    assert_eq!(code(validate_line_params(&p, 1_001)), invalid);
    p.max_line_per_record = 0;
    validate_line_params(&p, 1_001).unwrap();
    // The other fields take any value.
    let p = LineParams {
        reservation_fee_bps: 0,
        re_reserve_released: true,
        max_line_per_record: u64::MAX,
        min_reserve_step: u64::MAX,
    };
    validate_line_params(&p, MAX_MIN_BORROW).unwrap();
}

// ---------------------------------------------------------------- fee

#[test]
fn fee_for_a_year_at_10_percent_is_exact() {
    let delta = 1_000u128 * SECONDS_PER_YEAR as u128;
    assert_eq!(fee_for(1_000_000, delta, 0).unwrap(), (100_000, 0));
    // Zero rate, zero time or nothing reserved: nothing owed.
    assert_eq!(fee_for(1_000_000, 0, 0).unwrap(), (0, 0));
    assert_eq!(fee_for(0, delta, 0).unwrap(), (0, 0));
}

#[test]
fn fee_keeps_the_fraction_and_rounds_up_only_when_owed() {
    // One second at 1% on 1 USDaf: 1e6 * 100 / 3.15e11 is below one atom.
    let (whole, rem) = fee_for(1_000_000, 100, 0).unwrap();
    assert_eq!(whole, 0);
    assert_eq!(rem, 100_000_000);
    // Owed rounds the remainder up to one atom.
    assert_eq!(fee_owed(whole, rem).unwrap(), 1);
    assert_eq!(fee_owed(5, 0).unwrap(), 5);
    // Splitting the span gives the same total as one accrual.
    let (w1, r1) = fee_for(777_777, 12_345, 0).unwrap();
    let (w2, r2) = fee_for(777_777, 54_321, r1).unwrap();
    let (w, r) = fee_for(777_777, 12_345 + 54_321, 0).unwrap();
    assert_eq!((w1 + w2, r2), (w, r));
    // A remainder at or above the denominator is refused.
    assert_eq!(
        code(fee_for(1, 1, INTEREST_DENOMINATOR)),
        u32::from(LiquidityError::MathOverflow)
    );
    assert_eq!(code(fee_owed(u64::MAX, 1)), overflow());
}

#[test]
fn accrue_fee_adds_rate_times_seconds_unless_paused() {
    let a = accrue_fee(7, 100, 160, 250, false).unwrap();
    assert_eq!(
        a,
        FeeAccrual {
            accumulator_before: 7,
            accumulator_after: 7 + 250 * 60,
            rate_bps: 250,
            dt: 60,
            accrued_to: 160,
        }
    );
    // Paused: the accumulator stays, the clock moves.
    let a = accrue_fee(7, 100, 160, 250, true).unwrap();
    assert_eq!(
        (a.accumulator_after, a.rate_bps, a.dt, a.accrued_to),
        (7, 0, 60, 160)
    );
    // Zero rate: nothing accrues.
    let a = accrue_fee(7, 100, 160, 0, false).unwrap();
    assert_eq!((a.accumulator_after, a.accrued_to), (7, 160));
    // Backwards clock: nothing moves, not even the timestamp.
    let a = accrue_fee(7, 100, 40, 250, false).unwrap();
    assert_eq!((a.accumulator_after, a.dt, a.accrued_to), (7, 0, 100));
    // Overflow fails closed.
    assert_eq!(code(accrue_fee(u128::MAX, 0, 1, 1, false)), overflow());
}

#[test]
fn line_repayment_split_is_fee_then_interest_then_principal() {
    assert_eq!(split_line_repayment(3, 5, 10, 100).unwrap(), (3, 0, 0));
    assert_eq!(split_line_repayment(5, 5, 10, 100).unwrap(), (5, 0, 0));
    assert_eq!(split_line_repayment(12, 5, 10, 100).unwrap(), (5, 7, 0));
    assert_eq!(split_line_repayment(40, 5, 10, 100).unwrap(), (5, 10, 25));
    assert_eq!(split_line_repayment(115, 5, 10, 100).unwrap(), (5, 10, 100));
    assert_eq!(split_line_repayment(50, 0, 0, 100).unwrap(), (0, 0, 50));
    assert_eq!(code(split_line_repayment(116, 5, 10, 100)), overflow());
}

// ---------------------------------------------------------------- rate curve

#[test]
fn utilisation_edges() {
    assert_eq!(utilisation_wad(0, 0).unwrap(), 0);
    assert_eq!(utilisation_wad(1, 0).unwrap(), 0);
    assert_eq!(utilisation_wad(0, 1).unwrap(), WAD);
    assert_eq!(utilisation_wad(1, 1).unwrap(), WAD / 2);
    // 1/3 rounds up (a higher rate, in the pool's favour).
    assert_eq!(utilisation_wad(2, 1).unwrap(), WAD / 3 + 1);
    // 2/3 = 0.666..: rounds up too.
    assert_eq!(utilisation_wad(1, 2).unwrap(), 2 * WAD / 3 + 1);
    assert_eq!(utilisation_wad(u64::MAX, u64::MAX).unwrap(), WAD / 2);
    // Tiny debt in a huge pool still shows a positive utilisation.
    assert_eq!(utilisation_wad(u64::MAX, 1).unwrap(), 1);
    assert_eq!(utilisation_wad(0, u64::MAX).unwrap(), WAD);
    assert_eq!(utilisation_bps(WAD).unwrap(), 10_000);
    assert_eq!(utilisation_bps(WAD / 3).unwrap(), 3_333);
}

#[test]
fn rate_is_flat_to_the_kink() {
    let p = params();
    assert_eq!(borrow_rate_bps(0, &p).unwrap(), 500);
    assert_eq!(borrow_rate_bps(1, &p).unwrap(), 500);
    assert_eq!(borrow_rate_bps(WAD / 2, &p).unwrap(), 500);
}

#[test]
fn rate_is_linear_above_the_kink_rounded_up() {
    let p = params();
    // One unit above the kink: any positive excess rounds up to 1 bps.
    assert_eq!(borrow_rate_bps(WAD / 2 + 1, &p).unwrap(), 501);
    // 75%: half the slope.
    assert_eq!(borrow_rate_bps(WAD * 3 / 4, &p).unwrap(), 1_500);
    // 100%: base + slope.
    assert_eq!(borrow_rate_bps(WAD, &p).unwrap(), 2_500);
}

#[test]
fn rate_at_the_bound_and_above_it() {
    // A curve whose sum is exactly the bound reaches it at 100%.
    let mut p = params();
    p.slope_bps = MAX_RATE_BPS - p.base_rate_bps;
    assert_eq!(borrow_rate_bps(WAD, &p).unwrap(), MAX_RATE_BPS);
    // A stored curve above the bound (never written by a validated path) is
    // refused where it would exceed the bound, not clipped.
    p.slope_bps += 1;
    assert_eq!(borrow_rate_bps(WAD / 2, &p).unwrap(), 500);
    assert_eq!(
        code(borrow_rate_bps(WAD, &p)),
        u32::from(LiquidityError::InvalidRateParams)
    );
}

#[test]
fn rate_refuses_out_of_range_inputs() {
    let p = params();
    assert_eq!(code(borrow_rate_bps(WAD + 1, &p)), overflow());
    let mut p = params();
    p.kink_utilisation_bps = 0;
    assert_eq!(
        code(borrow_rate_bps(0, &p)),
        u32::from(LiquidityError::InvalidRateParams)
    );
}

// ---------------------------------------------------------------- interest

const YEAR: u64 = SECONDS_PER_YEAR;

#[test]
fn interest_denominator_is_bps_years() {
    assert_eq!(INTEREST_DENOMINATOR, 10_000 * 31_536_000);
}

#[test]
fn interest_for_zero_time_rate_or_principal_is_zero() {
    assert_eq!(interest_for(1_000_000, 0, 0).unwrap(), (0, 0));
    assert_eq!(interest_for(0, 1_000 * YEAR as u128, 0).unwrap(), (0, 0));
    assert_eq!(interest_for(0, 0, 7).unwrap(), (0, 7));
}

#[test]
fn interest_for_a_year_at_10_percent_is_exact() {
    assert_eq!(
        interest_for(1_000_000, 1_000 * YEAR as u128, 0).unwrap(),
        (100_000, 0)
    );
    // One atom at 10% for a year is a tenth of an atom: kept as the remainder.
    assert_eq!(
        interest_for(1, 1_000 * YEAR as u128, 0).unwrap(),
        (0, (1_000 * YEAR) as u64)
    );
}

#[test]
fn interest_for_one_second_keeps_the_fraction() {
    // 1,000,000 x 1,000 bps x 1 s = 1e9 over 3.1536e11.
    assert_eq!(
        interest_for(1_000_000, 1_000, 0).unwrap(),
        (0, 1_000_000_000)
    );
    assert_eq!(interest_owed(0, 1_000_000_000).unwrap(), 1);
    assert_eq!(interest_owed(5, 0).unwrap(), 5);
    assert_eq!(code(interest_owed(u64::MAX, 1)), overflow());
}

#[test]
fn interest_for_carries_the_remainder_into_whole_atoms() {
    let d = INTEREST_DENOMINATOR as u64;
    assert_eq!(interest_for(1, 1, d - 1).unwrap(), (1, 0));
    assert_eq!(interest_for(3, 1, d - 1).unwrap(), (1, 2));
    // A remainder at or above the denominator cannot come from this math.
    assert_eq!(code(interest_for(1, 1, d)), overflow());
}

#[test]
fn interest_for_overflow_fails_closed() {
    assert_eq!(code(interest_for(u64::MAX, u128::MAX, 0)), overflow());
    // Whole atoms past u64.
    assert_eq!(
        code(interest_for(u64::MAX, 2 * INTEREST_DENOMINATOR, 0)),
        overflow()
    );
}

#[test]
fn repayment_split_interest_first() {
    assert_eq!(split_repayment(10, 10, 100).unwrap(), (10, 0));
    assert_eq!(split_repayment(15, 10, 100).unwrap(), (10, 5));
    assert_eq!(split_repayment(110, 10, 100).unwrap(), (10, 100));
    assert_eq!(split_repayment(0, 10, 100).unwrap(), (0, 0));
    assert_eq!(split_repayment(50, 0, 100).unwrap(), (0, 50));
    assert_eq!(split_repayment(5, 10, 100).unwrap(), (5, 0));
    assert_eq!(code(split_repayment(111, 10, 100)), overflow());
}

// ---------------------------------------------------------------- accrual

#[test]
fn accrue_pool_without_principal_reads_no_rate() {
    let a = accrue(1_000, 0, 0, 100, 200, &params(), false).unwrap();
    assert_eq!(
        (a.accumulator_after, a.rate_bps, a.dt, a.accrued_to),
        (0, 0, 100, 200)
    );
    // An unset curve does not block it.
    let a = accrue(1_000, 0, 0, 100, 200, &DebtParams::default(), false).unwrap();
    assert_eq!(a.rate_bps, 0);
}

#[test]
fn accrue_pool_clock_backwards_is_a_no_op() {
    let a = accrue(1_000_000, 1_000_000, 9, 200, 100, &params(), false).unwrap();
    assert_eq!((a.dt, a.accumulator_after), (0, 9));
    // The timestamp stays where it was, so the seconds 100..200 are not
    // charged twice when the clock recovers.
    assert_eq!(a.accrued_to, 200);
    let a = accrue(1_000_000, 1_000_000, 9, 200, 200, &params(), false).unwrap();
    assert_eq!((a.dt, a.accumulator_after, a.accrued_to), (0, 9, 200));
    // Extremes of i64 do not overflow the difference.
    let a = accrue(
        1_000_000,
        1_000_000,
        0,
        i64::MAX,
        i64::MIN,
        &params(),
        false,
    )
    .unwrap();
    assert_eq!((a.dt, a.accrued_to), (0, i64::MAX));
}

#[test]
fn accrue_forward_adds_rate_times_seconds() {
    // cash 1, principal 1: 50% -> exactly the kink -> base rate 500 bps.
    let a = accrue(1_000_000, 1_000_000, 7, 100, 160, &params(), false).unwrap();
    assert_eq!(
        (a.dt, a.accrued_to, a.rate_bps, a.utilisation_bps),
        (60, 160, 500, 5_000)
    );
    assert_eq!(a.accumulator_after, 7 + 500 * 60);
    // Fully utilised: base + slope.
    let a = accrue(0, 1_000_000, 0, 0, 1, &params(), false).unwrap();
    assert_eq!(
        (a.utilisation_bps, a.rate_bps, a.accumulator_after),
        (10_000, 2_500, 2_500)
    );
}

#[test]
fn accrue_overflow_fails_closed() {
    assert_eq!(
        code(accrue(0, 1, u128::MAX, 0, 1, &params(), false)),
        overflow()
    );
}

#[test]
fn re_reservation_is_one_way() {
    let invalid = u32::from(LiquidityError::InvalidLineParams);
    let off = LineParams::default();
    let on = LineParams {
        re_reserve_released: true,
        ..off
    };
    validate_line_params_change(&off, &off).unwrap();
    validate_line_params_change(&off, &on).unwrap();
    validate_line_params_change(&on, &on).unwrap();
    assert_eq!(code(validate_line_params_change(&on, &off)), invalid);
    // Other fields change freely.
    let other = LineParams {
        reservation_fee_bps: 9,
        max_line_per_record: 5,
        min_reserve_step: 7,
        ..on
    };
    validate_line_params_change(&on, &other).unwrap();
}
