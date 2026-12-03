use super::*;
use crate::errors::{CopyError, VegaError};

/// $1 in price micro-units.
const USD: u64 = 1_000_000;
/// 1.0 base unit in base atoms.
const BASE: u64 = 1_000_000;
const LOT: u64 = 10_000;
const MID: u64 = 100_000 * USD;
const BUY: usize = SIDE_BUY as usize;
const SELL: usize = SIDE_SELL as usize;

fn code<T: std::fmt::Debug>(r: Result<T>) -> u32 {
    match r.expect_err("must refuse") {
        anchor_lang::error::Error::AnchorError(e) => e.error_code_number,
        other => panic!("unexpected {other:?}"),
    }
}

fn copy(e: CopyError) -> u32 {
    u32::from(e)
}

/// `[side][phase]` demand with only entries.
fn entries(buy: u64, sell: u64) -> [[u64; 2]; 2] {
    let mut d = [[0; 2]; 2];
    d[BUY][ENTRY] = buy;
    d[SELL][ENTRY] = sell;
    d
}

#[test]
fn one_maker_above_the_mid_lifts_the_slice_price_to_100_040() {
    let p = plan(
        entries(BASE, 6 * BASE / 10),
        Some(MID),
        &[(100_100 * USD, 4 * BASE / 10)],
        LOT,
    )
    .unwrap();
    assert_eq!(
        p,
        SlicePlan {
            excess_side: Some(SIDE_BUY),
            cross: 6 * BASE / 10,
            maker_total: 4 * BASE / 10,
            served: [0, BASE],
            slice_price: 100_040_000_000,
        }
    );
}

#[test]
fn a_smaller_maker_reserve_serves_less_at_100_025() {
    let p = plan(
        entries(BASE, 6 * BASE / 10),
        Some(MID),
        &[(100_100 * USD, 2 * BASE / 10)],
        LOT,
    )
    .unwrap();
    assert_eq!(p.served, [0, 8 * BASE / 10]);
    assert_eq!(p.slice_price, 100_025_000_000);
}

#[test]
fn no_makers_prices_at_the_mid() {
    let p = plan(entries(BASE, 6 * BASE / 10), Some(MID), &[], LOT).unwrap();
    assert_eq!(
        (
            p.excess_side,
            p.cross,
            p.maker_total,
            p.served,
            p.slice_price
        ),
        (Some(SIDE_BUY), 6 * BASE / 10, 0, [0, 6 * BASE / 10], MID)
    );
}

#[test]
fn no_deficit_needs_no_mid() {
    let p = plan(
        entries(0, BASE),
        None,
        &[(99_990 * USD, 6 * BASE / 10), (99_980 * USD, 4 * BASE / 10)],
        LOT,
    )
    .unwrap();
    assert_eq!(
        (p.excess_side, p.cross, p.maker_total, p.served),
        (Some(SIDE_SELL), 0, BASE, [0, BASE])
    );
    // A sell excess rounds down: 0.6 × 99,990 + 0.4 × 99,980 = 99,986.
    assert_eq!(p.slice_price, 99_986 * USD);
}

#[test]
fn balanced_demand_has_no_excess() {
    let p = plan(entries(BASE, BASE), Some(MID), &[], LOT).unwrap();
    assert_eq!(
        p,
        SlicePlan {
            excess_side: None,
            cross: BASE,
            maker_total: 0,
            served: [0, 0],
            slice_price: MID,
        }
    );
    // Nothing on either side: nothing to cross, nothing to price.
    let p = plan([[0; 2]; 2], None, &[], LOT).unwrap();
    assert_eq!(p.slice_price, 0);
    assert_eq!(p.excess_side, None);
    // Makers with no excess side cannot be used.
    assert_eq!(
        code(plan(entries(BASE, BASE), Some(MID), &[(MID, LOT)], LOT)),
        copy(CopyError::DemandMismatch)
    );
}

/// An excess side with no crossing and no maker has no capacity: nothing is
/// served and the slice price is 0, which the instructions must refuse or
/// skip rather than price a leg at.
#[test]
fn an_excess_with_no_capacity_serves_nothing_at_price_zero() {
    assert_eq!(
        plan(entries(BASE, 0), None, &[], LOT).unwrap(),
        SlicePlan {
            excess_side: Some(SIDE_BUY),
            cross: 0,
            maker_total: 0,
            served: [0, 0],
            slice_price: 0,
        }
    );
    let mut d = [[0; 2]; 2];
    d[SELL][EXIT] = LOT;
    assert_eq!(
        plan(d, None, &[], LOT).unwrap(),
        SlicePlan {
            excess_side: Some(SIDE_SELL),
            cross: 0,
            maker_total: 0,
            served: [0, 0],
            slice_price: 0,
        }
    );
}

/// When nothing is served of a phase that has demand, the bound still allows
/// one lot (the share rounds to zero, plus the remainder lot); the slice's
/// served totals, not this bound, refuse it.
#[test]
fn allowed_share_with_nothing_served_is_one_lot() {
    assert_eq!(allowed_share(BASE, 0, 4 * BASE, LOT).unwrap(), LOT);
    assert_eq!(
        allowed_share(LOT / 2, 0, 4 * BASE, LOT).unwrap(),
        LOT / 2,
        "never above sized"
    );
}

#[test]
fn buy_excess_rounds_up_sell_excess_rounds_down() {
    // C = 3 lots; N = 2 lots × mid + 1 lot × (mid + 1): N / C = mid + 1/3.
    let makers = [(MID + 1, LOT)];
    let buy = plan(entries(3 * LOT, 2 * LOT), Some(MID), &makers, LOT).unwrap();
    assert_eq!(
        buy.slice_price,
        MID + 1,
        "a buyer never pays less than N / C"
    );
    let makers = [(MID - 1, LOT)];
    let sell = plan(entries(2 * LOT, 3 * LOT), Some(MID), &makers, LOT).unwrap();
    assert_eq!(
        sell.slice_price,
        MID - 1,
        "a seller never receives more than N / C"
    );
    // Divisible: exact either way.
    let makers = [(MID + 3, LOT)];
    let exact = plan(entries(3 * LOT, 2 * LOT), Some(MID), &makers, LOT).unwrap();
    assert_eq!(exact.slice_price, MID + 1);
}

#[test]
fn exits_are_served_before_entries() {
    let mut d = [[0; 2]; 2];
    d[BUY][EXIT] = 5 * BASE / 10;
    d[BUY][ENTRY] = BASE;
    d[SELL][ENTRY] = 8 * BASE / 10;
    let p = plan(d, Some(MID), &[], LOT).unwrap();
    assert_eq!(p.cross, 8 * BASE / 10);
    assert_eq!(p.served, [5 * BASE / 10, 3 * BASE / 10]);
    // Exits above the capacity take it all; entries get nothing.
    d[BUY][EXIT] = 9 * BASE / 10;
    let p = plan(d, Some(MID), &[], LOT).unwrap();
    assert_eq!(p.served, [8 * BASE / 10, 0]);
}

#[test]
fn demand_mismatch_cases() {
    let mismatch = copy(CopyError::DemandMismatch);
    // Not a lot multiple, in any cell.
    for (side, phase) in [(BUY, EXIT), (BUY, ENTRY), (SELL, EXIT), (SELL, ENTRY)] {
        let mut d = entries(BASE, 6 * BASE / 10);
        d[side][phase] += 1;
        assert_eq!(
            code(plan(d, Some(MID), &[], LOT)),
            mismatch,
            "{side} {phase}"
        );
    }
    // Both sides have demand but there is no midpoint to cross at.
    assert_eq!(code(plan(entries(BASE, LOT), None, &[], LOT)), mismatch);
    // Makers above the excess left after crossing.
    assert_eq!(
        code(plan(
            entries(BASE, 6 * BASE / 10),
            Some(MID),
            &[(100_100 * USD, 4 * BASE / 10 + LOT)],
            LOT,
        )),
        mismatch
    );
    assert_eq!(
        code(plan(
            entries(BASE, 6 * BASE / 10),
            Some(MID),
            &[
                (100_100 * USD, 2 * BASE / 10),
                (100_200 * USD, 2 * BASE / 10 + LOT)
            ],
            LOT,
        )),
        mismatch
    );
    // A maker reserve of zero or off the lot grid is the maker's error.
    for reserve in [0, LOT + 1] {
        assert_eq!(
            code(plan(entries(BASE, 0), None, &[(MID, reserve)], LOT)),
            copy(CopyError::MakerReserve),
            "{reserve}"
        );
    }
    assert_eq!(
        code(plan(entries(BASE, 0), None, &[(0, LOT)], LOT)),
        copy(CopyError::InvalidPrice)
    );
    assert_eq!(
        code(plan(entries(0, 0), None, &[], 0)),
        copy(CopyError::InvalidLot)
    );
}

#[test]
fn allowed_share_of_four_followers_on_half_the_capacity() {
    // Four followers sized 1.0 each, demand 4.0, capacity 2.0: half each,
    // plus one lot for the settler's largest-remainder rounding.
    assert_eq!(
        allowed_share(BASE, 2 * BASE, 4 * BASE, LOT).unwrap(),
        BASE / 2 + LOT
    );
    // Capacity covers demand: the whole sized quantity.
    assert_eq!(allowed_share(BASE, 4 * BASE, 4 * BASE, LOT).unwrap(), BASE);
    assert_eq!(allowed_share(BASE, 5 * BASE, 4 * BASE, LOT).unwrap(), BASE);
    // A share below one lot still allows one lot, never more than sized.
    assert_eq!(allowed_share(LOT, 1, 4 * BASE, LOT).unwrap(), LOT);
    assert_eq!(allowed_share(3 * LOT, 1, 4 * BASE, LOT).unwrap(), LOT);
    // Nothing demanded: nothing allowed.
    assert_eq!(allowed_share(BASE, BASE, 0, LOT).unwrap(), 0);
    // The share rounds down to a lot before the extra lot.
    assert_eq!(
        allowed_share(BASE, BASE, 3 * BASE, LOT).unwrap(),
        330_000 + LOT
    );
    assert_eq!(
        code(allowed_share(BASE, BASE, 3 * BASE, 0)),
        copy(CopyError::InvalidLot)
    );
}

#[test]
fn midpoint_rejects_one_sided_locked_crossed_wide_or_out_of_band() {
    let bbo = copy(CopyError::BboInvalid);
    let index = MID;
    // One-sided: either price missing.
    assert_eq!(code(midpoint(0, MID + USD, index, 0, 0)), bbo);
    assert_eq!(code(midpoint(MID - USD, 0, index, 0, 0)), bbo);
    // Locked and crossed.
    assert_eq!(code(midpoint(MID, MID, index, 0, 0)), bbo);
    assert_eq!(code(midpoint(MID + USD, MID - USD, index, 0, 0)), bbo);
    // Spread 20 bps of the index: allowed at a 20 bps ceiling, refused at 19.
    let (bid, ask) = (MID - 100 * USD, MID + 100 * USD);
    assert_eq!(midpoint(bid, ask, index, 20, 0).unwrap(), MID);
    assert_eq!(code(midpoint(bid, ask, index, 19, 0)), bbo);
    // Midpoint 10 bps above the index: inside a 10 bps band, outside 9.
    let (bid, ask) = (MID + 99 * USD, MID + 101 * USD);
    assert_eq!(midpoint(bid, ask, index, 0, 10).unwrap(), MID + 100 * USD);
    assert_eq!(
        code(midpoint(bid, ask, index, 0, 9)),
        copy(CopyError::SliceBand)
    );
    // Odd sum: rounded down to a price micro-unit.
    assert_eq!(midpoint(MID, MID + 1, index, 0, 0).unwrap(), MID);
    // Ceilings need an index to measure against.
    assert_eq!(
        code(midpoint(MID, MID + 1, 0, 1, 0)),
        copy(CopyError::InvalidPrice)
    );
}

#[test]
fn within_band_is_inclusive_and_off_at_zero() {
    assert!(within_band(1, MID, 0));
    assert!(within_band(MID + 10 * USD, MID, 1));
    assert!(within_band(MID - 10 * USD, MID, 1));
    assert!(!within_band(MID + 10 * USD + 1, MID, 1));
    assert!(!within_band(MID - 10 * USD - 1, MID, 1));
    assert!(within_band(u64::MAX, u64::MAX, 10_000));
    assert!(!within_band(1, 0, 1));
}

#[test]
fn leg_gaps_and_the_residual() {
    assert_eq!(
        leg_gap(BASE, 100_040 * USD, MID).unwrap(),
        (40 * USD * BASE) as i128
    );
    assert_eq!(
        leg_gap(BASE, MID, 100_040 * USD).unwrap(),
        -((40 * USD * BASE) as i128)
    );
    assert_eq!(leg_gap(0, MID, MID + 1).unwrap(), 0);
    assert_eq!(code(leg_gap(BASE, 0, MID)), copy(CopyError::InvalidPrice));
    assert_eq!(residual_after(5, -5).unwrap(), 0);
    assert_eq!(code(residual_after(5, -6)), copy(CopyError::PriceResidual));
    assert_eq!(
        code(residual_after(i128::MAX, 1)),
        u32::from(VegaError::MathOverflow)
    );
}

const M: u64 = u64::MAX;
const OVERFLOW: u32 = 6000 + VegaError::MathOverflow as u32;

#[test]
fn demand_on_both_phases_of_a_side_at_u64_max_overflows() {
    assert_eq!(code(plan([[M; 2]; 2], Some(M), &[], 1)), OVERFLOW);
}

#[test]
fn reservations_summing_past_u64_max_overflow() {
    assert_eq!(
        code(plan(entries(M, 0), None, &[(1, M), (1, 1)], 1)),
        OVERFLOW
    );
}

#[test]
fn a_full_u64_slice_with_one_maker_atom_prices_at_u64_max() {
    // C = M; N = (M − 1) × M + 1 × M = M², exactly divisible.
    assert_eq!(
        plan(entries(M, M - 1), Some(M), &[(M, 1)], 1).unwrap(),
        SlicePlan {
            excess_side: Some(SIDE_BUY),
            cross: M - 1,
            maker_total: 1,
            served: [0, M],
            slice_price: M,
        }
    );
}

#[test]
fn makers_only_at_u64_max_price_at_u64_max() {
    assert_eq!(
        plan(entries(M, 0), None, &[(M, M / 2), (M, M / 2)], 1).unwrap(),
        SlicePlan {
            excess_side: Some(SIDE_BUY),
            cross: 0,
            maker_total: M - 1,
            served: [0, M - 1],
            slice_price: M,
        }
    );
}

#[test]
fn a_u64_max_slice_from_a_one_micro_mid_rounds_up_once() {
    // N = (2^63 − 1) × 1 + 2^63 × M; N / M = 2^63 + (2^63 − 1) / M, rounded up.
    let p = plan(entries(M, M / 2), Some(1), &[(M, M - M / 2)], 1).unwrap();
    assert_eq!(p.slice_price, (1u64 << 63) + 1);
    assert_eq!(
        plan(entries(M, M / 2), Some(M), &[(M, M - M / 2)], 1)
            .unwrap()
            .slice_price,
        M
    );
}

#[test]
fn leg_gaps_at_u64_max() {
    // M × (M − 1) is above i128::MAX: refused, never wrapped.
    assert_eq!(code(leg_gap(M, M, 1)), OVERFLOW);
    assert_eq!(code(leg_gap(M, 1, M)), OVERFLOW);
    assert_eq!(leg_gap(M, M, M).unwrap(), 0);
    assert_eq!(leg_gap(M, M, M - 1).unwrap(), i128::from(M));
    assert_eq!(leg_gap(M, M - 1, M).unwrap(), -i128::from(M));
}

#[test]
fn allowed_share_and_midpoint_at_u64_max() {
    // floor(M × (M − 1) / M) = M − 1, plus one lot = M.
    assert_eq!(allowed_share(M, M - 1, M, 1).unwrap(), M);
    assert_eq!(midpoint(M - 1, M, M, 10_000, 10_000).unwrap(), M - 1);
}

#[test]
fn prefix_of_best_first_fills_keeps_residual_non_negative() {
    let makers = [
        (100_050 * USD, 2 * BASE / 10),
        (100_100 * USD, 2 * BASE / 10),
        (100_200 * USD, 2 * BASE / 10),
    ];
    let cross = 6 * BASE / 10;
    let p = plan(entries(12 * BASE / 10, cross), Some(MID), &makers, LOT).unwrap();
    assert_eq!(p.slice_price, 100_058_333_334, "ceil(120,070 / 1.2)");
    // Every buyer pays the slice price; the deficit seller receives the mid,
    // each maker its own price. Crossing first, then makers best first, one
    // lot at a time: every prefix keeps the residual at or above zero.
    let mut fills: Vec<u64> = vec![MID; (cross / LOT) as usize];
    for (price, reserve) in makers {
        fills.extend(std::iter::repeat(price).take((reserve / LOT) as usize));
    }
    let mut residual = 0i128;
    for seller in fills {
        residual = residual_after(residual, leg_gap(LOT, p.slice_price, seller).unwrap()).unwrap();
    }
    // The whole slice leaves less than one price micro-unit per base atom
    // served, in the venue's favour.
    let capacity = i128::from(p.cross + p.maker_total);
    assert!(residual >= 0 && residual < capacity, "{residual}");
    assert_eq!(
        residual,
        i128::from(12 * BASE / 10) * 100_058_333_334 - 120_070 * i128::from(USD) * i128::from(BASE)
    );
}

#[test]
fn demand_shape_exact_values() {
    let shape = |excess_side, cross, room| DemandShape {
        excess_side,
        cross,
        room,
    };
    assert_eq!(demand_shape([[0; 2]; 2], LOT).unwrap(), shape(None, 0, 0));
    // Equal sides: all crossed, nothing left for makers.
    let mut d = entries(BASE, BASE);
    assert_eq!(demand_shape(d, LOT).unwrap(), shape(None, BASE, 0));
    // Exits and entries of a side add up.
    d[BUY][EXIT] = 2 * LOT;
    assert_eq!(
        demand_shape(d, LOT).unwrap(),
        shape(Some(SIDE_BUY), BASE, 2 * LOT)
    );
    assert_eq!(
        demand_shape(entries(BASE, 3 * BASE), LOT).unwrap(),
        shape(Some(SIDE_SELL), BASE, 2 * BASE)
    );
    assert_eq!(
        demand_shape(entries(0, BASE), LOT).unwrap(),
        shape(Some(SIDE_SELL), 0, BASE)
    );
    assert_eq!(code(demand_shape(d, 0)), copy(CopyError::InvalidLot));
    assert_eq!(
        code(demand_shape(entries(LOT + 1, 0), LOT)),
        copy(CopyError::DemandMismatch)
    );
    let mut over = [[0; 2]; 2];
    over[BUY] = [u64::MAX - u64::MAX % LOT, LOT];
    assert_eq!(
        code(demand_shape(over, LOT)),
        u32::from(VegaError::MathOverflow)
    );
}

#[test]
fn maker_band_is_the_narrower_of_slice_and_fill_bands() {
    assert_eq!(maker_band_bps(200, 500), 200);
    assert_eq!(maker_band_bps(500, 200), 200);
    // A slice band of 0 is off, so the fill band alone binds.
    assert_eq!(maker_band_bps(0, 300), 300);
    assert_eq!(maker_band_bps(300, 0), 300);
    assert_eq!(maker_band_bps(0, 0), 0);
}
