use super::*;
use crate::instructions::copy::copy_mandate::CopyMode;

fn code<T: std::fmt::Debug>(r: Result<T>) -> u32 {
    match r.expect_err("must refuse") {
        anchor_lang::error::Error::AnchorError(e) => e.error_code_number,
        other => panic!("unexpected error: {other:?}"),
    }
}

fn overflow_code() -> u32 {
    u32::from(VegaError::MathOverflow)
}

/// One base unit, in atoms.
const UNIT: u128 = 1_000_000;
/// $1 in cash units.
const DOLLAR: u128 = 1_000_000_000_000;

// ── mul_div_floor ──

#[test]
fn mul_div_floor_matches_exact_division() {
    for (a, b, d) in [
        (0u128, 5, 3),
        (7, 3, 2),
        (10, 10, 3),
        (u128::MAX, 1, 1),
        (u128::MAX, 1, 7),
    ] {
        assert_eq!(mul_div_floor(a, b, d), Some(a * b / d), "{a} {b} {d}");
    }
    assert_eq!(
        mul_div_floor(u128::MAX, u128::MAX, u128::MAX),
        Some(u128::MAX)
    );
    assert_eq!(mul_div_floor(u128::MAX, 3, 3), Some(u128::MAX));
    // 2^127 × 4 / 2 = 2^128: does not fit.
    assert_eq!(mul_div_floor(1 << 127, 4, 2), None);
    assert_eq!(mul_div_floor(1 << 127, 4, 4), Some(1 << 127));
    assert_eq!(mul_div_floor(1, 1, 0), None);
    // Floors: (2^128 - 1) × 2 / 3 rounds down.
    let exact = (u128::MAX / 3) * 2 + ((u128::MAX % 3) * 2) / 3;
    assert_eq!(mul_div_floor(u128::MAX, 2, 3), Some(exact));
}

#[test]
fn mul_div_floor_agrees_with_a_small_reference() {
    // Exhaustive over small values where the product fits.
    for a in 0u128..40 {
        for b in 0u128..40 {
            for d in 1u128..12 {
                assert_eq!(mul_div_floor(a, b, d), Some(a * b / d));
            }
        }
    }
    // Wide products checked through the identity a×b = q×d + r.
    for (a, b, d) in [
        (u128::MAX - 7, u64::MAX as u128 + 3, u128::MAX / 5 + 11),
        (1u128 << 100, 1 << 90, (1 << 63) + 1),
        (
            123_456_789_012_345_678_901_234,
            987_654_321_098_765_432_109,
            10_000_000_000_000_000_000_000_007,
        ),
    ] {
        let q = mul_div_floor(a, b, d).unwrap();
        // q ≤ a×b/d < q+1  ⇔  q×d ≤ a×b < (q+1)×d, compared as 256-bit pairs.
        let lower = mul_wide(q, d);
        let upper = mul_wide(q + 1, d);
        let product = mul_wide(a, b);
        assert!(lower <= product && product < upper, "{a} {b} {d}");
    }
}

// ── effective budget ──

#[test]
fn effective_budget_shrinks_with_losses_only() {
    let budget = 4_000_000_000u64; // $4,000
    let cash = 4_000 * DOLLAR;
    assert_eq!(effective_budget(budget, 0).unwrap(), cash);
    assert_eq!(
        effective_budget(budget, (500 * DOLLAR) as i128).unwrap(),
        cash,
        "gains never grow it"
    );
    assert_eq!(
        effective_budget(budget, -((500 * DOLLAR) as i128)).unwrap(),
        3_500 * DOLLAR
    );
    assert_eq!(
        effective_budget(budget, -(cash as i128)).unwrap(),
        0,
        "exactly used up"
    );
    assert_eq!(
        effective_budget(budget, -(cash as i128) - 1).unwrap(),
        0,
        "never negative"
    );
    assert_eq!(effective_budget(budget, i128::MIN).unwrap(), 0);
    assert_eq!(effective_budget(0, 0).unwrap(), 0);
    assert_eq!(
        effective_budget(u64::MAX, i128::MAX).unwrap(),
        u128::from(u64::MAX) * CASH_PER_QUOTE_UNIT
    );
}

// ── equity ──

#[test]
fn zero_negative_or_stale_equity_is_refused() {
    assert_eq!(check_equity(1, 9, 9).unwrap(), 1);
    assert_eq!(check_equity(i128::MAX, 9, 9).unwrap(), i128::MAX as u128);
    assert_eq!(code(check_equity(0, 9, 9)), 9501);
    assert_eq!(code(check_equity(-1, 9, 9)), 9501);
    assert_eq!(code(check_equity(i128::MIN, 9, 9)), 9501);
    assert_eq!(code(check_equity(100, 8, 9)), 9502);
    assert_eq!(code(check_equity(100, 10, 9)), 9502);
    // Staleness is checked first: a stale non-positive reading is stale.
    assert_eq!(code(check_equity(0, 8, 9)), 9502);
    assert_eq!(code(desired_quantity(1, 1, 0)), 9501);
}

// ── desired size ──

#[test]
fn desired_size_is_proportional_and_rounds_down() {
    // Leader with $10,000 trades 2 units; a $4,000 budget copies 0.8 units.
    let eq = 10_000 * DOLLAR;
    assert_eq!(
        desired_quantity(2 * UNIT, 4_000 * DOLLAR, eq).unwrap(),
        800_000
    );
    // 1 atom × 1/3 rounds to 0, never up.
    assert_eq!(desired_quantity(1, 1, 3).unwrap(), 0);
    assert_eq!(desired_quantity(2, 1, 3).unwrap(), 0);
    assert_eq!(desired_quantity(3, 1, 3).unwrap(), 1);
    // A budget larger than the leader's equity copies more than the leader.
    assert_eq!(desired_quantity(UNIT, 2 * eq, eq).unwrap(), 2 * UNIT);
    assert_eq!(desired_quantity(0, eq, eq).unwrap(), 0);
    assert_eq!(desired_quantity(UNIT, 0, eq).unwrap(), 0);
}

#[test]
fn desired_size_at_maximum_values() {
    let max_budget = effective_budget(u64::MAX, 0).unwrap();
    // The largest leader quantity times the largest budget over 1 does not fit.
    assert_eq!(
        code(desired_quantity(u128::MAX, max_budget, 1)),
        overflow_code()
    );
    // Over a matching equity it is exact.
    assert_eq!(
        desired_quantity(u128::MAX, max_budget, max_budget).unwrap(),
        u128::MAX
    );
    // A u64 fill times the largest budget needs more than 128 bits; over an
    // equity of 2^64 the result fits: (2^64 - 1) × B / 2^64 = B - ceil(B / 2^64)
    // and B / 2^64 is just under 10^6.
    let q = desired_quantity(u64::MAX as u128, max_budget, 1u128 << 64).unwrap();
    assert_eq!(q, max_budget - 1_000_000);
    assert_eq!(
        code(desired_quantity(u64::MAX as u128, max_budget, 1)),
        overflow_code()
    );
}

// ── lots, notional and caps ──

#[test]
fn lots_round_down_and_a_zero_lot_is_refused() {
    let lot = 10_000; // 0.01 unit
    assert_eq!(round_down_to_lot(0, lot).unwrap(), 0);
    assert_eq!(round_down_to_lot(9_999, lot).unwrap(), 0);
    assert_eq!(round_down_to_lot(10_000, lot).unwrap(), 10_000);
    assert_eq!(round_down_to_lot(19_999, lot).unwrap(), 10_000);
    assert_eq!(round_down_to_lot(u128::MAX, 1).unwrap(), u128::MAX);
    assert_eq!(
        round_down_to_lot(u128::MAX, u64::MAX).unwrap() % u128::from(u64::MAX),
        0
    );
    assert_eq!(code(round_down_to_lot(5, 0)), 9503);
}

#[test]
fn notional_converts_to_quantity_rounding_down() {
    // $100 at $50,000 per unit = 0.002 units = 2,000 atoms.
    assert_eq!(
        notional_to_quantity(100_000_000, 50_000_000_000).unwrap(),
        2_000
    );
    // $1 at $3 per unit = 333,333.33… atoms → 333,333.
    assert_eq!(notional_to_quantity(1_000_000, 3_000_000).unwrap(), 333_333);
    assert_eq!(notional_to_quantity(0, 1).unwrap(), 0);
    assert_eq!(
        notional_to_quantity(u64::MAX, 1).unwrap(),
        u128::from(u64::MAX) * BASE_ATOMS_PER_UNIT
    );
    assert_eq!(code(notional_to_quantity(1, 0)), 9504);
}

#[test]
fn rooms_follow_limits_and_off_ceilings() {
    assert_eq!(room(100, 30), Some(70));
    assert_eq!(room(100, 100), Some(0));
    assert_eq!(room(100, 101), Some(0));
    assert_eq!(ceiling_room(0, 5), None, "0 is off");
    assert_eq!(ceiling_room(100, 30), Some(70));
    assert_eq!(ceiling_room(100, 200), Some(0));
}

/// Price $1 per unit: one atom of room per quote micro-unit.
const PRICE: u64 = 1_000_000;

#[test]
fn full_partial_and_skip() {
    let lot = 100;
    // No limits: full, rounded down to the lot.
    assert_eq!(
        size_entry(1_050, PRICE, lot, &[]).unwrap(),
        CopyDecision::Full(1_000)
    );
    assert_eq!(
        size_entry(1_050, PRICE, lot, &[None, None]).unwrap(),
        CopyDecision::Full(1_000)
    );
    // Room exactly at the rounded desired size: still full.
    assert_eq!(
        size_entry(1_050, PRICE, lot, &[Some(1_000)]).unwrap(),
        CopyDecision::Full(1_000)
    );
    // Room one above: full; one below: partial at the lot below.
    assert_eq!(
        size_entry(1_000, PRICE, lot, &[Some(1_001)]).unwrap(),
        CopyDecision::Full(1_000)
    );
    assert_eq!(
        size_entry(1_000, PRICE, lot, &[Some(999)]).unwrap(),
        CopyDecision::Partial(900)
    );
    // The tightest of several rooms wins.
    assert_eq!(
        size_entry(1_000, PRICE, lot, &[Some(800), None, Some(500), Some(700)]).unwrap(),
        CopyDecision::Partial(500)
    );
    // Zero room, zero desired, or below one lot: skip.
    assert_eq!(
        size_entry(1_000, PRICE, lot, &[Some(0)]).unwrap(),
        CopyDecision::Skip
    );
    assert_eq!(size_entry(0, PRICE, lot, &[]).unwrap(), CopyDecision::Skip);
    assert_eq!(size_entry(99, PRICE, lot, &[]).unwrap(), CopyDecision::Skip);
    assert_eq!(
        size_entry(1_000, PRICE, lot, &[Some(99)]).unwrap(),
        CopyDecision::Skip
    );
    // Exactly one lot.
    assert_eq!(
        size_entry(100, PRICE, lot, &[]).unwrap(),
        CopyDecision::Full(100)
    );
    assert_eq!(
        size_entry(1_000, PRICE, lot, &[Some(100)]).unwrap(),
        CopyDecision::Partial(100)
    );
}

#[test]
fn the_lot_is_the_minimum_order_so_less_than_one_is_skipped() {
    // min_order_size 500: sizes are whole multiples, never rounded up to one.
    let min = 500;
    assert_eq!(
        size_entry(500, PRICE, min, &[]).unwrap(),
        CopyDecision::Full(500)
    );
    assert_eq!(
        size_entry(499, PRICE, min, &[]).unwrap(),
        CopyDecision::Skip
    );
    assert_eq!(
        size_entry(1_499, PRICE, min, &[]).unwrap(),
        CopyDecision::Full(1_000)
    );
    assert_eq!(
        size_entry(1_000, PRICE, min, &[Some(499)]).unwrap(),
        CopyDecision::Skip
    );
    assert_eq!(
        size_entry(1_000, PRICE, min, &[Some(500)]).unwrap(),
        CopyDecision::Partial(500)
    );
    assert_eq!(
        size_entry(1_000, PRICE, min, &[Some(501)]).unwrap(),
        CopyDecision::Partial(500)
    );
}

#[test]
fn sizing_refuses_bad_inputs_and_survives_max_values() {
    assert_eq!(code(size_entry(1, PRICE, 0, &[])), 9503);
    assert_eq!(code(size_entry(1, 0, 1, &[Some(1)])), 9504);
    // A zero price with no room to convert is never divided by.
    assert_eq!(size_entry(5, 0, 1, &[None]).unwrap(), CopyDecision::Full(5));
    assert_eq!(
        size_entry(u128::MAX, 1, 1, &[]).unwrap(),
        CopyDecision::Full(u128::MAX)
    );
    assert_eq!(
        size_entry(u128::MAX, 1, u64::MAX, &[]).unwrap(),
        CopyDecision::Full(u128::MAX - u128::MAX % u128::from(u64::MAX))
    );
    let cap = u128::from(u64::MAX) * BASE_ATOMS_PER_UNIT;
    assert_eq!(
        size_entry(u128::MAX, 1, 1, &[Some(u64::MAX)]).unwrap(),
        CopyDecision::Partial(cap)
    );
}

#[test]
fn rounding_never_increases_a_size() {
    for desired in [0u128, 1, 99, 100, 101, 12_345, 1_000_000] {
        for lot in [1u64, 7, 100, 1_000] {
            for limit in [None, Some(0u64), Some(50), Some(5_000)] {
                match size_entry(desired, PRICE, lot, &[limit]).unwrap() {
                    CopyDecision::Full(q) | CopyDecision::Partial(q) => {
                        assert!(q <= desired && q % u128::from(lot) == 0);
                        if let Some(l) = limit {
                            assert!(q <= u128::from(l));
                        }
                    }
                    CopyDecision::Skip => {}
                }
            }
        }
    }
}

// ── intent ──

#[test]
fn intent_classification() {
    assert_eq!(classify(0, 5).unwrap(), Intent::Open);
    assert_eq!(classify(0, -5).unwrap(), Intent::Open);
    assert_eq!(classify(5, 8).unwrap(), Intent::Increase);
    assert_eq!(classify(-5, -8).unwrap(), Intent::Increase);
    assert_eq!(classify(8, 5).unwrap(), Intent::Decrease);
    assert_eq!(classify(-8, -5).unwrap(), Intent::Decrease);
    assert_eq!(classify(8, 0).unwrap(), Intent::Close);
    assert_eq!(classify(-8, 0).unwrap(), Intent::Close);
    assert_eq!(classify(8, -3).unwrap(), Intent::Flip);
    assert_eq!(classify(-8, 3).unwrap(), Intent::Flip);
    assert_eq!(classify(i128::MIN, i128::MAX).unwrap(), Intent::Flip);
    assert_eq!(code(classify(0, 0)), 9505);
    assert_eq!(code(classify(5, 5)), 9505);
}

#[test]
fn legs_for_each_intent_in_copy_mode() {
    let c = CopyMode::Copy;
    assert_eq!(
        copy_legs(0, 5, c).unwrap(),
        CopyLegs {
            intent: Intent::Open,
            exit: None,
            entry: Some(Entry {
                side: SIDE_BUY,
                leader_quantity: 5
            })
        }
    );
    assert_eq!(
        copy_legs(-5, -8, c).unwrap(),
        CopyLegs {
            intent: Intent::Increase,
            exit: None,
            entry: Some(Entry {
                side: SIDE_SELL,
                leader_quantity: 3
            })
        }
    );
    assert_eq!(
        copy_legs(8, 2, c).unwrap(),
        CopyLegs {
            intent: Intent::Decrease,
            exit: Some(ExitShare::Fraction { reduced: 6, of: 8 }),
            entry: None
        }
    );
    assert_eq!(
        copy_legs(-8, 0, c).unwrap(),
        CopyLegs {
            intent: Intent::Close,
            exit: Some(ExitShare::All),
            entry: None
        }
    );
}

#[test]
fn a_flip_is_a_full_exit_then_an_entry_the_other_way() {
    // Long 8 to short 3: exit everything held, then sell for the new 3.
    let legs = copy_legs(8, -3, CopyMode::Copy).unwrap();
    assert_eq!(
        legs,
        CopyLegs {
            intent: Intent::Flip,
            exit: Some(ExitShare::All),
            entry: Some(Entry {
                side: SIDE_SELL,
                leader_quantity: 3
            })
        }
    );
    // Sized on the new direction only, not the net 11 traded.
    let legs = copy_legs(-2, 10, CopyMode::Copy).unwrap();
    assert_eq!(
        legs.entry,
        Some(Entry {
            side: SIDE_BUY,
            leader_quantity: 10
        })
    );
    // The follower's exit follows its holding.
    assert_eq!(exit_quantity(4_000, ExitShare::All, 100).unwrap(), 4_000);
    assert_eq!(exit_side(4_000), Some(SIDE_SELL));
}

#[test]
fn fade_reverses_the_entry_side_and_exits_still_reduce() {
    let f = CopyMode::Fade;
    assert_eq!(entry_side(SIDE_BUY, f).unwrap(), SIDE_SELL);
    assert_eq!(entry_side(SIDE_SELL, f).unwrap(), SIDE_BUY);
    assert_eq!(entry_side(SIDE_BUY, CopyMode::Copy).unwrap(), SIDE_BUY);
    assert_eq!(entry_side(SIDE_SELL, CopyMode::Copy).unwrap(), SIDE_SELL);
    assert_eq!(
        copy_legs(0, 5, f).unwrap().entry,
        Some(Entry {
            side: SIDE_SELL,
            leader_quantity: 5
        })
    );
    assert_eq!(
        copy_legs(0, -5, f).unwrap().entry,
        Some(Entry {
            side: SIDE_BUY,
            leader_quantity: 5
        })
    );
    // Leader long 8 → short 3; a fading follower is short, so it buys to exit
    // and buys again to open long.
    let legs = copy_legs(8, -3, f).unwrap();
    assert_eq!(
        legs.entry,
        Some(Entry {
            side: SIDE_BUY,
            leader_quantity: 3
        })
    );
    assert_eq!(exit_side(-4_000), Some(SIDE_BUY));
    // Leader decreases a long by half; the fading short holding halves too.
    let share = copy_legs(8, 4, f).unwrap().exit.unwrap();
    assert_eq!(exit_quantity(-4_000, share, 100).unwrap(), 2_000);
}

#[test]
fn fractional_exit_of_the_attributed_holding() {
    let half = ExitShare::Fraction { reduced: 4, of: 8 };
    assert_eq!(exit_quantity(1_000, half, 100).unwrap(), 500);
    // A third of 1,000 atoms at a lot of 100: 333 → 300, rounded down.
    let third = ExitShare::Fraction { reduced: 1, of: 3 };
    assert_eq!(exit_quantity(1_000, third, 100).unwrap(), 300);
    assert_eq!(exit_quantity(-1_000, third, 1).unwrap(), 333);
    // A fraction that rounds below one lot exits nothing.
    assert_eq!(
        exit_quantity(
            1_000,
            ExitShare::Fraction {
                reduced: 1,
                of: 100
            },
            100
        )
        .unwrap(),
        0
    );
    // Whole fraction is the whole holding.
    assert_eq!(
        exit_quantity(1_000, ExitShare::Fraction { reduced: 8, of: 8 }, 100).unwrap(),
        1_000
    );
    // A full exit is exact even when the holding is not a lot multiple.
    assert_eq!(exit_quantity(1_050, ExitShare::All, 100).unwrap(), 1_050);
    // Extremes.
    assert_eq!(
        exit_quantity(i128::MIN, ExitShare::All, 1).unwrap(),
        i128::MIN.unsigned_abs()
    );
    assert_eq!(
        exit_quantity(
            i128::MAX,
            ExitShare::Fraction {
                reduced: u128::MAX,
                of: u128::MAX
            },
            1
        )
        .unwrap(),
        i128::MAX as u128
    );
    // Malformed fractions and a zero lot are refused.
    assert_eq!(
        code(exit_quantity(
            1,
            ExitShare::Fraction { reduced: 1, of: 0 },
            1
        )),
        9505
    );
    assert_eq!(
        code(exit_quantity(
            1,
            ExitShare::Fraction { reduced: 2, of: 1 },
            1
        )),
        9505
    );
    assert_eq!(code(exit_quantity(1, ExitShare::All, 0)), 9503);
}

#[test]
fn no_holding_means_no_exit() {
    for share in [ExitShare::All, ExitShare::Fraction { reduced: 1, of: 2 }] {
        assert_eq!(exit_quantity(0, share, 100).unwrap(), 0);
    }
    assert_eq!(exit_side(0), None);
}

#[test]
fn end_to_end_increase_sizing() {
    // Leader with $10,000 equity goes from 1 to 3 units at $2,000.
    // Follower: $4,000 budget, $500 realized loss → $3,500 effective.
    // Desired = 2 units × 3,500 / 10,000 = 0.7 units; lot 0.01 units.
    let legs = copy_legs((UNIT) as i128, (3 * UNIT) as i128, CopyMode::Copy).unwrap();
    let entry = legs.entry.unwrap();
    let budget = effective_budget(4_000_000_000, -((500 * DOLLAR) as i128)).unwrap();
    let equity = check_equity((10_000 * DOLLAR) as i128, 77, 77).unwrap();
    let desired = desired_quantity(entry.leader_quantity, budget, equity).unwrap();
    assert_eq!(desired, 700_000);
    let price = 2_000_000_000; // $2,000
                               // Budget room $1,000 → 0.5 units; position room off; min order 0.01 units.
    let d = size_entry(
        desired,
        price,
        10_000,
        &[room(1_000_000_000, 0), ceiling_room(0, 0)],
    )
    .unwrap();
    assert_eq!(d, CopyDecision::Partial(500_000));
}

#[test]
fn a_side_byte_that_is_neither_buy_nor_sell_is_refused() {
    for side in [2u8, 3, 0x80, u8::MAX] {
        for mode in [CopyMode::Copy, CopyMode::Fade] {
            assert_eq!(code(entry_side(side, mode)), 9506, "side {side} {mode:?}");
        }
    }
}

#[test]
fn cash_converts_to_quote_rounding_down() {
    assert_eq!(cash_to_quote_floor(0), 0);
    assert_eq!(cash_to_quote_floor(999_999), 0);
    assert_eq!(cash_to_quote_floor(1_000_000), 1);
    assert_eq!(cash_to_quote_floor(1_999_999), 1);
    // Losses round toward negative infinity: never smaller in quote units.
    assert_eq!(cash_to_quote_floor(-1), -1);
    assert_eq!(cash_to_quote_floor(-1_000_000), -1);
    assert_eq!(cash_to_quote_floor(-1_000_001), -2);
    assert_eq!(cash_to_quote_floor(i128::MAX), i128::MAX / 1_000_000);
    assert_eq!(cash_to_quote_floor(i128::MIN), i128::MIN / 1_000_000 - 1);
    // Round trip from quote units is exact.
    for q in [1i128, 7, 1_000_000, -3] {
        assert_eq!(cash_to_quote_floor(q * CASH_PER_QUOTE_UNIT as i128), q);
    }
    assert_eq!(CASH_PER_QUOTE_UNIT, 1_000_000);
    assert_eq!(BASE_ATOMS_PER_UNIT, 1_000_000);
}

// ── Slice helpers ──

#[test]
fn notional_rounds_up_never_down() {
    // 1.5 units at $3.000001: 4.5000015 quote units → 4.500002.
    assert_eq!(notional_up(1_500_000, 3_000_001).unwrap(), 4_500_002);
    assert_eq!(notional_up(UNIT, 100_000_000_000).unwrap(), 100_000_000_000);
    assert_eq!(notional_up(0, 100).unwrap(), 0);
    assert_eq!(
        notional_up(1, 1).unwrap(),
        1,
        "any positive exposure counts at least one unit"
    );
    assert_eq!(code(notional_up(u128::MAX, 2)), overflow_code());
    assert_eq!(
        code(notional_up(u128::from(u64::MAX) * UNIT * 2, u64::MAX)),
        overflow_code()
    );
}

#[test]
fn tolerance_counts_only_the_adverse_side_inclusive_at_the_boundary() {
    // 1% of 100,000,000 is 1,000,000.
    assert!(
        adverse_within(101_000_000, 100_000_000, SIDE_BUY, 100),
        "buy at the boundary"
    );
    assert!(
        !adverse_within(101_000_001, 100_000_000, SIDE_BUY, 100),
        "buy one unit beyond"
    );
    assert!(!adverse_within(101_000_000, 100_000_000, SIDE_BUY, 99));
    assert!(
        adverse_within(99_000_000, 100_000_000, SIDE_SELL, 100),
        "sell at the boundary"
    );
    assert!(
        !adverse_within(98_999_999, 100_000_000, SIDE_SELL, 100),
        "sell one unit beyond"
    );
    // The favourable side always passes, even a zero tolerance.
    assert!(adverse_within(50_000_000, 100_000_000, SIDE_BUY, 0));
    assert!(adverse_within(150_000_000, 100_000_000, SIDE_SELL, 0));
    assert!(adverse_within(5, 5, SIDE_BUY, 0));
    assert!(!adverse_within(6, 5, SIDE_BUY, 0));
    assert!(adverse_within(u64::MAX, u64::MAX, SIDE_SELL, 10_000));
    assert!(
        !adverse_within(1, 0, SIDE_BUY, 10_000),
        "no reference, no pass"
    );
    assert!(
        !adverse_within(1, 1, 2, 10_000),
        "invalid side never passes"
    );
}

#[test]
fn slippage_is_reported_in_bps_rounded_up() {
    assert_eq!(
        adverse_slippage_bps(101_000_000, 100_000_000, SIDE_BUY).unwrap(),
        100
    );
    assert_eq!(
        adverse_slippage_bps(101_000_001, 100_000_000, SIDE_BUY).unwrap(),
        101
    );
    assert_eq!(
        adverse_slippage_bps(99_000_000, 100_000_000, SIDE_BUY).unwrap(),
        0,
        "favourable"
    );
    assert_eq!(
        adverse_slippage_bps(98_999_999, 100_000_000, SIDE_SELL).unwrap(),
        101
    );
    assert_eq!(
        code(adverse_slippage_bps(1, 0, SIDE_BUY)),
        u32::from(CopyError::InvalidPrice)
    );
    assert_eq!(
        code(adverse_slippage_bps(1, 1, 2)),
        u32::from(CopyError::InvalidSide)
    );
}

#[test]
fn an_opposite_holding_is_detected_before_any_entry() {
    assert!(holds_opposite(5, SIDE_SELL));
    assert!(holds_opposite(-5, SIDE_BUY));
    assert!(!holds_opposite(5, SIDE_BUY));
    assert!(!holds_opposite(-5, SIDE_SELL));
    assert!(!holds_opposite(0, SIDE_BUY) && !holds_opposite(0, SIDE_SELL));
    // Exactly the cases `after_entry` would refuse: the slice checks first, so
    // that refusal is never reached for a follower's own state.
    for (holding, side) in [
        (5i128, SIDE_SELL),
        (-5, SIDE_BUY),
        (5, SIDE_BUY),
        (0, SIDE_SELL),
    ] {
        assert_eq!(
            after_entry(holding, 0, side, 1, 1).is_err(),
            holds_opposite(holding, side),
            "{holding} {side}"
        );
    }
}

#[test]
fn mul_div_ceil_rounds_up_only_when_inexact() {
    assert_eq!(mul_div_ceil(10, 10, 5), Some(20));
    assert_eq!(mul_div_ceil(10, 10, 3), Some(34));
    assert_eq!(mul_div_ceil(0, 10, 3), Some(0));
    assert_eq!(mul_div_ceil(1, 1, 0), None);
    assert_eq!(
        mul_div_ceil(u128::MAX, u128::MAX, u128::MAX),
        Some(u128::MAX)
    );
    assert_eq!(mul_div_ceil(u128::MAX, 2, 2), Some(u128::MAX));
    assert_eq!(mul_div_ceil(u128::MAX, 3, 2), None, "does not fit");
}

#[test]
fn an_exit_only_reduces_the_actual_position() {
    assert_eq!(cap_exit(10, 10, 4), 4, "a follower who closed part by hand");
    assert_eq!(cap_exit(10, 10, 20), 10);
    assert_eq!(cap_exit(10, -10, -3), 3);
    assert_eq!(cap_exit(10, 10, 0), 0, "flat");
    assert_eq!(cap_exit(10, 10, -5), 0, "other side");
    assert_eq!(cap_exit(10, -10, 5), 0, "other side");
    assert_eq!(cap_exit(10, 0, 5), 0, "no holding");
}

#[test]
fn exits_reduce_the_notional_pro_rata_rounding_up() {
    assert_eq!(after_exit(10, 1_000, 3).unwrap(), (7, 700));
    assert_eq!(after_exit(-10, 1_000, 3).unwrap(), (-7, 700));
    // 1,000 × 2 / 3 = 666.67 → 667 left (never understated).
    assert_eq!(after_exit(3, 1_000, 1).unwrap(), (2, 667));
    assert_eq!(after_exit(10, 1_000, 10).unwrap(), (0, 0));
    assert_eq!(after_exit(10, 1_000, 0).unwrap(), (10, 1_000));
    assert_eq!(after_exit(0, 0, 0).unwrap(), (0, 0));
    assert_eq!(code(after_exit(10, 1_000, 11)), overflow_code());
    assert_eq!(
        after_exit(i128::MIN + 1, u64::MAX, 1).unwrap().0,
        i128::MIN + 2
    );
}

#[test]
fn entries_grow_the_holding_on_its_side_only() {
    assert_eq!(after_entry(0, 0, SIDE_BUY, 5, 50).unwrap(), (5, 50));
    assert_eq!(after_entry(0, 0, SIDE_SELL, 5, 50).unwrap(), (-5, 50));
    assert_eq!(after_entry(5, 50, SIDE_BUY, 5, 60).unwrap(), (10, 110));
    assert_eq!(after_entry(-5, 50, SIDE_SELL, 5, 60).unwrap(), (-10, 110));
    assert_eq!(
        code(after_entry(5, 50, SIDE_SELL, 1, 1)),
        u32::from(CopyError::NoPositionChange)
    );
    assert_eq!(
        code(after_entry(-5, 50, SIDE_BUY, 1, 1)),
        u32::from(CopyError::NoPositionChange)
    );
    assert_eq!(
        code(after_entry(0, 0, 2, 1, 1)),
        u32::from(CopyError::InvalidSide)
    );
    assert_eq!(
        code(after_entry(0, u64::MAX, SIDE_BUY, 1, 1)),
        overflow_code()
    );
    assert_eq!(
        code(after_entry(0, 0, SIDE_BUY, u128::MAX, 1)),
        overflow_code()
    );
}

#[test]
fn attribution_is_clamped_to_the_actual_position() {
    assert_eq!(clamp_to_actual(10, 1_000, 10).unwrap(), (10, 1_000));
    assert_eq!(
        clamp_to_actual(10, 1_000, 25).unwrap(),
        (10, 1_000),
        "manual extra is not attributed"
    );
    assert_eq!(clamp_to_actual(10, 1_000, 4).unwrap(), (4, 400));
    assert_eq!(clamp_to_actual(-10, 1_000, -4).unwrap(), (-4, 400));
    assert_eq!(clamp_to_actual(10, 1_000, 0).unwrap(), (0, 0));
    assert_eq!(clamp_to_actual(10, 1_000, -3).unwrap(), (0, 0));
    assert_eq!(clamp_to_actual(0, 0, 7).unwrap(), (0, 0));
}

#[test]
fn turnover_window_restarts_after_its_length() {
    assert_eq!(
        turnover_window(100, 7, 0, 10_000),
        (100, 7),
        "no window: unchanged"
    );
    assert_eq!(turnover_window(100, 7, 60, 100), (100, 7));
    assert_eq!(turnover_window(100, 7, 60, 159), (100, 7));
    assert_eq!(
        turnover_window(100, 7, 60, 160),
        (160, 0),
        "the window ends at start + length"
    );
    assert_eq!(
        turnover_window(0, 0, 60, 1_000),
        (1_000, 0),
        "a fresh mandate opens its first window"
    );
    assert_eq!(
        turnover_window(200, 7, 60, 100),
        (100, 0),
        "a start in the future is not trusted"
    );
    assert_eq!(
        turnover_window(i64::MAX, 7, 60, 0),
        (0, 0),
        "an end that does not fit restarts"
    );
}

#[test]
fn intent_tags_are_the_variant_index() {
    for (intent, tag) in [
        (Intent::Open, 0u8),
        (Intent::Increase, 1),
        (Intent::Decrease, 2),
        (Intent::Close, 3),
        (Intent::Flip, 4),
    ] {
        assert_eq!(intent.try_to_vec().unwrap(), vec![tag]);
    }
}

#[test]
fn a_copy_tolerance_is_capped_at_a_quarter_of_the_maintenance_margin() {
    // 5% maintenance: at most 125 bps; 3%: 75; rounded down (301 → 75).
    assert_eq!(effective_tolerance_bps(1_000, 500), 125);
    assert_eq!(effective_tolerance_bps(1_000, 300), 75);
    assert_eq!(effective_tolerance_bps(1_000, 301), 75);
    // A tighter mandate tolerance is never loosened.
    assert_eq!(effective_tolerance_bps(50, 500), 50);
    assert_eq!(effective_tolerance_bps(125, 500), 125);
    assert_eq!(effective_tolerance_bps(u16::MAX, u16::MAX), u16::MAX / 4);
    assert_eq!(effective_tolerance_bps(100, 0), 0);
}
